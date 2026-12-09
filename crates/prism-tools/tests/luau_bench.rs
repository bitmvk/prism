//! Luau hook timings (`docs/plans/luau-builtins.md`, "Speed"): hook-call microbenchmarks on
//! the example tools and the presence halo port, and a bake looping over a 1 MP image. They
//! print numbers and check nothing; run them with
//! `cargo test --release -p prism-tools --test luau_bench -- --ignored --nocapture`.

use prism_core::color::WorkingSpace;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::params::{ParamValue, Params};
use prism_core::tool::{BakeCtx, CpuImage, Ctx, LuauScript, ToolDef};
use std::path::Path;
use std::time::{Duration, Instant};

/// The best of 5 rounds of `n` calls of `f`, per call.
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
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples").join(name);
    let mut def = ToolDef::from_dir(&dir).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    def
}

/// `builtin.presence` with its halo from the Luau port, and params with every stage on.
fn presence() -> (ToolDef, Params) {
    let mut def = prism_tools::tools().into_iter().find(|t| t.id.0 == "builtin.presence").unwrap();
    def.callbacks = Default::default();
    def.luau = Some(LuauScript {
        api: 1,
        source: include_str!("luau/presence_halo.luau").into(),
    });
    prism_luau::attach(&mut def).unwrap();
    let mut p = def.default_params();
    let ParamValue::Struct(s) = p.0.get_mut("presence").unwrap() else {
        panic!("presence is a struct")
    };
    for key in ["dehaze", "texture", "clarity"] {
        s.insert(key.to_string(), ParamValue::Float(20.0));
    }
    (def, p)
}

#[test]
#[ignore = "prints timings"]
fn hook_calls() {
    let ctx = Ctx::new(0.25, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0));
    let spot = example("spotlight");
    let p = spot.default_params();
    let handles = spot.callbacks.handles.clone().unwrap();
    let drag = spot.callbacks.drag.clone().unwrap();
    let t_handles = per_call(20_000, || {
        std::hint::black_box(handles(&p, &ctx));
    });
    let mut q = p.clone();
    let mut i = 0u32;
    let t_drag = per_call(20_000, || {
        i += 1;
        let x = 0.2 + (i % 100) as f32 * 0.005;
        drag(&mut q, &ctx, if i.is_multiple_of(2) { "center" } else { "edge" }, Pt::new(x, 0.4));
    });
    let (pres, pp) = presence();
    let halo = pres.callbacks.halo.clone().unwrap();
    let t_halo = per_call(20_000, || {
        std::hint::black_box(halo(&pp, &ctx));
    });
    // A new `ctx` every call (two scales in turn): what converting `ctx` costs, which an
    // unchanged one saves.
    let ctx2 = Ctx::new(0.5, ctx.source_size, ctx.frame);
    let mut flip = false;
    let t_halo_ctx = per_call(20_000, || {
        flip = !flip;
        std::hint::black_box(halo(&pp, if flip { &ctx } else { &ctx2 }));
    });
    // The halo from 4 threads at once: per call, from wall time.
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
    assert!(prism_luau::take_errors().is_empty());
    println!("spotlight handles: {t_handles:?}/call");
    println!("spotlight drag:    {t_drag:?}/call");
    println!("presence halo:     {t_halo:?}/call");
    println!("presence halo, ctx changing every call: {t_halo_ctx:?}/call");
    println!("presence halo ×4 threads: {t_halo4:?}/call (wall time / calls)");
}

/// A tool whose bake writes each pixel's luma, doubled and clipped, into a 1-channel mask.
const BAKE_TOML: &str = r#"
id = "bench.bake"
version = 1
name = "Bench"
icon = "i.svg"
[luau]
api = 1
[kind]
type = "pixel"
wgsl = "s.wgsl"
[[params]]
key = "mask"
label = "Mask"
kind = "blob"
"#;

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
#[ignore = "prints timings"]
fn bake_loop_1mp() {
    let mut def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(BAKE_TOML.as_bytes().to_vec()),
        "i.svg" | "s.wgsl" => Some(Vec::new()),
        "tool.luau" => Some(BAKE_LUAU.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    prism_luau::attach(&mut def).unwrap();
    let bake = def.callbacks.bake.clone().unwrap();
    let size = Size::new(1000, 1000);
    let data: Vec<[f32; 4]> = (0..1_000_000).map(|i| [(i % 1000) as f32 / 1000.0, 0.5, 0.25, 1.0]).collect();
    let best = (0..3)
        .map(|_| {
            let cx = BakeCtx {
                input: CpuImage { size, data: data.clone() },
                working: WorkingSpace::default(),
                ctx: Ctx::new(1.0, size, Rect::from_size(1.0, 1.0)),
                params: def.default_params(),
                cancel: Default::default(),
            };
            let t = Instant::now();
            pollster::block_on(bake(cx)).unwrap();
            t.elapsed()
        })
        .min()
        .unwrap();
    println!("bake loop over 1 MP: {best:?}");
}
