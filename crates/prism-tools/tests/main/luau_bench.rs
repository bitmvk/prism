use crate::common;
use prism_core::color::WorkingSpace;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::params::{ParamValue, Params};
use prism_core::tool::Caller;
use prism_core::tool::{BakeCtx, CpuImage, Ctx, ToolDef};
use std::path::Path;
use std::time::{Duration, Instant};

fn per_call(n: u32, mut f: impl FnMut()) -> Duration {
    (0..5)
        .map(|_| {
            let t = Instant::now();
            for _ in 0..n {
                f();
            }
            t.elapsed() / n
        })
        .min()
        .unwrap()
}

fn example(name: &str) -> ToolDef {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let mut def = ToolDef::from_dir(&dir).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    def
}

fn presence() -> (ToolDef, Params) {
    let def = common::builtin_variant("bitmvk.presence");
    let mut p = def.default_params();
    let ParamValue::Struct(s) = p.value_mut("presence").unwrap() else {
        panic!("presence is a struct")
    };
    for key in ["dehaze", "texture", "clarity"] {
        s.insert(key.to_string(), ParamValue::Float(20.0));
    }
    (def, p)
}

#[test]
#[ignore = "prints timings: cargo test --release -p prism-tools --test main luau_bench:: -- --ignored --nocapture"]
fn hook_calls() {
    let ctx = Ctx::new(0.25, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0));
    let spot = example("spotlight");
    let p = spot.default_params();
    let handles = |p: &prism_core::Params, c: &Ctx| {
        spot.callbacks
            .handles(Caller::Gesture, p, c)
            .defined()
            .unwrap()
            .unwrap()
    };
    let drag = |p: &mut prism_core::Params, c: &Ctx, id: &str, at: Pt| {
        spot.drag(Caller::Gesture, p, c, id, at)
            .defined()
            .unwrap()
            .unwrap()
    };
    let t_handles = per_call(20_000, || {
        std::hint::black_box(handles(&p, &ctx));
    });
    let mut q = p.clone();
    let mut i = 0u32;
    let t_drag = per_call(20_000, || {
        i += 1;
        let x = 0.2 + (i % 100) as f32 * 0.005;
        drag(
            &mut q,
            &ctx,
            if i.is_multiple_of(2) {
                "center"
            } else {
                "edge"
            },
            Pt::new(x, 0.4),
        );
    });
    let (pres, pp) = presence();
    let halo = |p: &prism_core::Params, c: &Ctx| pres.reach(Caller::Plan, p, c).unwrap();
    let t_halo = per_call(20_000, || {
        std::hint::black_box(halo(&pp, &ctx));
    });
    let ctx2 = Ctx::new(0.5, ctx.source_size, ctx.frame);
    let mut flip = false;
    let t_halo_ctx = per_call(20_000, || {
        flip = !flip;
        std::hint::black_box(halo(&pp, if flip { &ctx } else { &ctx2 }));
    });
    let n = 20_000u32;
    let t = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..n {
                    std::hint::black_box(halo(&pp, &ctx));
                }
            });
        }
    });
    let t_halo4 = t.elapsed() / (4 * n);
    let haze_probe = pres.callbacks.frame_probe().unwrap().clone();
    let largest_probe = prism_core::tool::ProbeCtx {
        input: prism_core::tool::CpuImage {
            size: Size::new(128, 128),
            data: (0..128 * 128)
                .map(|i| [(i % 97) as f32 / 97.0, (i % 61) as f32 / 61.0, 0.5, 1.0])
                .collect(),
        },
        working: Default::default(),
        ctx: ctx.clone(),
    };
    let t_haze_probe = per_call(50, || {
        std::hint::black_box(haze_probe.compute(&pp, &largest_probe).value.unwrap());
    });
    println!("presence haze probe of 128×128: {t_haze_probe:?}/call");
    println!("spotlight handles: {t_handles:?}/call");
    println!("spotlight drag:    {t_drag:?}/call");
    println!("presence halo:     {t_halo:?}/call");
    println!("presence halo, ctx changing every call: {t_halo_ctx:?}/call");
    println!("presence halo ×4 threads: {t_halo4:?}/call (wall time / calls)");
}

const BAKE_TOML_BODY: &str = r#"
id = "bench.bake"
version = 1
name = "Bench"
icon = "i.svg"
[kind]
type = "pixel"
wgsl = "s.wgsl"
[[params]]
key = "mask"
label = "Mask"
kind = "blob"
"#;

fn bake_toml() -> &'static str {
    static STATED: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| prism_core::package::in_this_package_format(BAKE_TOML_BODY));
    &STATED
}

const BAKE_LUAU: &str = r#"
return { bake = function(input, p, ctx)
  local w, h = input:size()
  local out = prism.blob(w, h, 1)
  local line = buffer.create(w * 4)
  for y, row in input:rows() do
    for x = 0, w - 1 do
      local i = x * 16
      local l = 0.2126 * buffer.readf32(row, i) + 0.7152 * buffer.readf32(row, i + 4)
        + 0.0722 * buffer.readf32(row, i + 8)
      buffer.writef32(line, x * 4, if l > 0.5 then 1 else l * 2)
    end
    out:set_row(y, line)
  end
  return { mask = out }
end }
"#;

#[test]
#[ignore = "prints timings: cargo test --release -p prism-tools --test main luau_bench:: -- --ignored --nocapture"]
fn bake_loop_1mp() {
    let mut def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(bake_toml().as_bytes().to_vec()),
        "i.svg" | "s.wgsl" => Some(Vec::new()),
        "tool.luau" => Some(BAKE_LUAU.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    prism_luau::attach(&mut def, &prism_luau::Host::without_capabilities()).unwrap();
    let bake = def.callbacks.bake().unwrap().clone();
    let size = Size::new(1000, 1000);
    let data: Vec<[f32; 4]> = (0..1_000_000)
        .map(|i| [(i % 1000) as f32 / 1000.0, 0.5, 0.25, 1.0])
        .collect();
    let best = (0..3)
        .map(|_| {
            let cx = BakeCtx {
                input: CpuImage {
                    size,
                    data: data.clone(),
                },
                working: WorkingSpace::default(),
                ctx: Ctx::new(1.0, size, Rect::from_size(1.0, 1.0)),
                params: def.default_params(),
                cancel: Default::default(),
            };
            let t = Instant::now();
            pollster::block_on(bake(cx)).value.unwrap();
            t.elapsed()
        })
        .min()
        .unwrap();
    println!("bake loop over 1 MP: {best:?}");
}

fn value<T: std::fmt::Debug>(outcome: prism_core::tool::HookOutcome<T>) -> T {
    match outcome {
        prism_core::tool::HookOutcome::Value(v) => v,
        other => panic!("the hook gave no value: {other:?}"),
    }
}

fn set_field(p: &mut Params, group: &str, key: &str, v: impl Into<ParamValue>) {
    let Some(ParamValue::Struct(m)) = p.value_mut(group) else {
        panic!("missing struct param `{group}`");
    };
    m.insert(key.to_string(), v.into());
}

fn guide(start: Pt, end: Pt) -> ParamValue {
    ParamValue::Struct(std::collections::BTreeMap::from([
        ("start".to_string(), ParamValue::Point(start)),
        ("end".to_string(), ParamValue::Point(end)),
        ("enabled".to_string(), ParamValue::Bool(true)),
    ]))
}

fn luau_on_change(def: &ToolDef) -> impl Fn(&mut Params, &Ctx, &prism_core::ParamPath) + '_ {
    |p, c, path| {
        let unchanged = p.at(path).cloned();
        let writes =
            value(
                def.callbacks
                    .on_change(Caller::Gesture, p, c, path, unchanged.as_ref()),
            );
        def.params
            .apply_writes(p, &writes)
            .unwrap_or_else(|e| panic!("{}'s on_change wrote {e}", def.name));
    }
}

#[test]
#[ignore = "prints timings: cargo test --release -p prism-tools --test main luau_bench:: -- --ignored --nocapture"]
fn geometry_hook_calls() {
    let c = Ctx::new(0.25, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0));
    let geometry = common::builtin_variant("bitmvk.geometry");
    let cb = &geometry.callbacks;
    let inverse = |p: &Params, c: &Ctx, at: Pt| value(cb.inverse(Caller::Gesture, p, c, at));
    let forward = |p: &Params, c: &Ctx, at: Pt| value(cb.forward(Caller::Gesture, p, c, at));
    let handles = |p: &Params, c: &Ctx| value(cb.handles(Caller::Gesture, p, c));
    let drag = |p: &mut Params, c: &Ctx, id: &str, at: Pt| {
        value(geometry.drag(Caller::Gesture, p, c, id, at))
    };
    let mut p = geometry.default_params();
    for (key, v) in [
        ("vertical", 20.0f32),
        ("horizontal", -10.0),
        ("rotate", 5.0),
        ("distortion", 15.0),
        ("scale", 130.0),
    ] {
        set_field(&mut p, "geometry", key, v);
    }
    set_field(
        &mut p,
        "crop",
        "rect",
        Rect::new(Pt::new(0.1, 0.1), Pt::new(0.8, 0.6)),
    );
    let at = Pt::new(0.3, 0.4);
    let luau_only = |what: &str, lua: std::time::Duration| {
        println!("{what:<34} luau {lua:>10.2?}");
    };
    luau_only(
        "geometry inverse, per point",
        per_call(20_000, || {
            std::hint::black_box(inverse(&p, &c, at));
        }),
    );
    luau_only(
        "geometry forward, per point",
        per_call(20_000, || {
            std::hint::black_box(forward(&p, &c, at));
        }),
    );
    let region_samples: Vec<Pt> = (0..36)
        .map(|k| Pt::new(0.1 + 0.02 * k as f32, 0.2 + 0.01 * k as f32))
        .collect();
    let mut other = p.clone();
    set_field(&mut other, "geometry", "vertical", 21.0f32);
    let alternating = [&p, &other];
    let mut call = 0usize;
    let mut next_params = || {
        call += 1;
        alternating[call % 2]
    };
    luau_only(
        "geometry inverse, 36 region samples, params changing every call",
        per_call(2_000, || {
            std::hint::black_box(value(cb.inverse_each(
                Caller::Plan,
                next_params(),
                &c,
                &region_samples,
            )));
        }),
    );
    let mut i = 0u32;
    let mut r = p.clone();
    let t_lua = per_call(20_000, || {
        i += 1;
        drop(std::hint::black_box(handles(&r, &c)));
        drag(
            &mut r,
            &c,
            "br",
            Pt::new(0.7 + (i % 100) as f32 * 0.001, 0.55),
        );
    });
    luau_only("geometry crop drag (handles + drag)", t_lua);
    let on_change = luau_on_change(&geometry);
    let path = prism_core::param_path!("geometry.vertical").clone();
    let mut r = p.clone();
    luau_only(
        "geometry on_change (Constrain fit)",
        per_call(200, || on_change(&mut r, &c, &path)),
    );

    let mut p = geometry.default_params();
    set_field(&mut p, "geometry", "distortion", 72.43039f32);
    set_field(&mut p, "geometry", "rotate", -42.816757f32);
    set_field(&mut p, "geometry", "offset_y", -99.999f32);
    let guides = [
        ((0.1509797, 0.99527466), (0.9266524, 0.15361863)),
        ((0.77961403, 0.8033347), (0.0068434477, 0.8595406)),
        ((0.5386829, 0.8320712), (0.94304526, 0.25980955)),
    ];
    let guides = guides.map(|(a, b)| guide(Pt::new(a.0, a.1), Pt::new(b.0, b.1)));
    set_field(
        &mut p,
        "geometry",
        "guides",
        ParamValue::List(guides.to_vec()),
    );
    let square = Ctx::new(0.25, Size::new(4000, 4000), Rect::from_size(1.0, 1.0));
    let path = prism_core::param_path!("geometry.guides").clone();
    luau_only(
        "geometry on_change (guide solve, worst)",
        per_call(20, || on_change(&mut p.clone(), &square, &path)),
    );
}
