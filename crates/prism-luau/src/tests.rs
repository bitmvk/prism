use super::*;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::params::{ParamValue, Stroke, StrokePoint};
use prism_core::tool::{Ctx, HandleShape, Phase, StrokeEvent};

const PARAMS: &str = r#"
[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.0, min = -1.0, max = 1.0 } }

[[params]]
key = "count"
label = "Count"
kind = { int = { default = 1, min = 0, max = 10 } }

[[params]]
key = "on"
label = "On"
kind = { bool = { default = false } }

[[params]]
key = "mode"
label = "Mode"
kind = { enum = { default = 0, options = ["As Shot", { key = "custom", label = "Custom…" }] } }

[[params]]
key = "tone"
label = "Tone"
kind = { color = { default = [0.1, 0.2, 0.3] } }

[[params]]
key = "center"
label = "Center"
kind = { point = { default = { x = 0.5, y = 0.25 } } }

[[params]]
key = "box"
label = "Box"
kind = { rect = { default = { min = { x = 0.0, y = 0.0 }, max = { x = 1.0, y = 0.5 } } } }

[[params]]
key = "curve"
label = "Curve"
kind = { curve = {} }

[[params]]
key = "range"
label = "Range"
kind = { range = { default = { lo = 0.2, hi = 0.8, feather = 0.1 } } }

[[params]]
key = "wheel"
label = "Wheel"
kind = { wheel = {} }

[[params]]
key = "ramp"
label = "Ramp"
kind = { gradient = {} }

[[params]]
key = "matrix"
label = "Matrix"
kind = { matrix3 = {} }

[[params]]
key = "strokes"
label = "Strokes"
kind = "strokes"

[[params]]
key = "mask"
label = "Mask"
kind = "blob"

[[params]]
key = "model"
label = "Model"
kind = { text = { default = "a" } }

[[params]]
key = "band"
label = "Band"
kind = { struct = { fields = [
  { key = "hue", label = "Hue", kind = { float = { default = 0.0, min = 0.0, max = 360.0 } } },
  { key = "on", label = "On", kind = { bool = { default = true } } },
] } }

[[params]]
key = "stops"
label = "Stops"
kind = { list = { item = { float = { default = 0.5, min = 0.0, max = 1.0 } }, default_len = 2 } }
"#;

/// A pixel tool `id` with every param kind and `luau` as its `tool.luau`.
fn tool(id: &str, luau: &str) -> Result<ToolDef, String> {
    let toml = format!(
        "id = \"{id}\"\nversion = 2\nname = \"Test\"\nicon = \"i.svg\"\n\n[luau]\napi = 1\n\n\
         [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n{PARAMS}"
    );
    let luau = luau.to_string();
    let mut def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(toml.clone().into_bytes()),
        "i.svg" => Some(b"<svg/>".to_vec()),
        "s.wgsl" => Some(b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".to_vec()),
        "tool.luau" => Some(luau.clone().into_bytes()),
        _ => None,
    })
    .map_err(|e| e.to_string())?;
    attach(&mut def)?;
    Ok(def)
}

fn ctx() -> Ctx {
    Ctx::new(0.5, Size::new(4000, 3000), Rect::from_size(1.0, 0.75))
}

/// The errors queued for `id`.
fn errors_of(id: &str) -> Vec<String> {
    let mut mine = Vec::new();
    let mut e = errors();
    e.queued.retain(|h| {
        let ours = h.tool.0 == id;
        if ours {
            mine.push(h.message.clone());
        }
        !ours
    });
    mine
}

#[test]
fn the_sandbox_has_only_the_safe_libraries() {
    let def = tool(
        "t.sandbox",
        r#"
        local absent = { "io", "os", "require", "loadstring", "debug", "collectgarbage",
          "getfenv", "setfenv", "print", "coroutine", "utf8", "gcinfo", "newproxy" }
        local present = { "math", "string", "table", "bit32", "buffer", "vector", "prism",
          "pairs", "pcall", "setmetatable" }
        local hooks = {}
        function hooks.halo(p, ctx)
          for _, name in absent do assert(_G[name] == nil, name .. " is reachable") end
          for _, name in present do assert(_G[name] ~= nil, name .. " is missing") end
          assert(prism.api == 1 and prism.f32(0.1) ~= 0.1 and prism.f32(0.5) == 0.5)
          assert(not pcall(function() math.floor = nil end), "libraries are read-only")
          assert(not pcall(function() prism.api = 2 end), "prism is read-only")
          assert(not pcall(function() ctx.scale = 2 end), "ctx is read-only")
          assert(not pcall(function() ctx.frame.x1 = 2 end), "ctx is read-only throughout")
          return 7
        end
        return hooks
        "#,
    )
    .unwrap();
    let halo = def.callbacks.halo.as_ref().unwrap();
    assert_eq!(halo(&def.default_params(), &ctx()), 7, "{:?}", errors_of("t.sandbox"));
}

#[test]
fn a_bad_script_fails_the_load() {
    let cases = [
        ("return 1", "must return a table"),
        ("return { halo = 1 }", "`halo` is a number"),
        ("return { roi = function() end }", "unknown hook `roi`"),
        ("return { bake = function() end }", "isn't supported"),
        ("return { lens_warp = function() end }", "compiled built-ins"),
        ("return {", "tool.luau:1"),
        ("error('boom')", "boom"),
        ("while true do end", "ran longer"),
    ];
    for (src, want) in cases {
        let e = tool("t.bad", src).err().unwrap_or_else(|| panic!("{src} loaded"));
        assert!(e.contains(want), "{src}: {e}");
    }
}

#[test]
fn halo_in_both_files_is_refused() {
    let toml = "id = \"t.halo\"\nversion = 1\nname = \"T\"\nicon = \"i.svg\"\nhalo = 2\n\
                [luau]\napi = 1\n[kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n";
    let mut def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(toml.as_bytes().to_vec()),
        "i.svg" | "s.wgsl" => Some(Vec::new()),
        "tool.luau" => Some(b"return { halo = function() return 1 end }".to_vec()),
        _ => None,
    })
    .unwrap();
    assert!(attach(&mut def).unwrap_err().contains("also set in tool.toml"));
}

#[test]
fn params_round_trip_unchanged() {
    let def = tool("t.round", "return { drag = function(p, ctx, id, at) end }").unwrap();
    let mut p = def.default_params();
    p.set("mode", ParamValue::Enum(1));
    p.set(
        "strokes",
        vec![Stroke {
            points: vec![StrokePoint {
                at: Pt::new(0.1, 0.2),
                pressure: 0.5,
            }],
            radius: 0.03,
            hardness: 0.5,
            flow: 1.0,
            erase: true,
        }],
    );
    p.set("mask", ParamValue::Blob(Some(prism_core::params::BlobRef("m1".into()))));
    let before = p.clone();
    (def.callbacks.drag.as_ref().unwrap())(&mut p, &ctx(), "x", Pt::new(0.0, 0.0));
    assert_eq!(p, before, "{:?}", errors_of("t.round"));
}

#[test]
fn hooks_see_and_write_plain_values() {
    let def = tool(
        "t.values",
        r#"
        return {
          drag = function(p, ctx, id, at)
            assert(p.mode == "as_shot")
            assert(p.tone.g > 0.19 and p.tone.g < 0.21)
            assert(p.box.x1 == 1 and #p.curve == 2 and p.curve[2].y == 1)
            assert(p.range.hi > 0.79 and p.matrix[2][2] == 1 and p.model == "a")
            assert(#p.stops == 2 and p.band.on == true)
            assert(ctx.source_size.w == 4000 and ctx.frame.y1 == 0.75 and ctx.as_shot == nil)
            p.center = at
            p.mode = "custom"
            p.amount = 5          -- clamped to 1
            p.count = -3          -- clamped to 0
            p.band.hue = 90
            p.stops[3] = 0.25
            p.ramp = nil          -- back to its default
            table.insert(p.curve, 2, { x = 0.5, y = 0.6 })
          end,
        }
        "#,
    )
    .unwrap();
    let mut p = def.default_params();
    p.set("ramp", ParamValue::Gradient(Default::default()));
    (def.callbacks.drag.as_ref().unwrap())(&mut p, &ctx(), "c", Pt::new(0.3, 0.4));
    assert!(errors_of("t.values").is_empty(), "{:?}", errors_of("t.values"));
    assert_eq!(p.get::<Pt>("center"), Some(Pt::new(0.3, 0.4)));
    assert_eq!(p.get::<usize>("mode"), Some(1));
    assert_eq!(p.get::<f32>("amount"), Some(1.0));
    assert_eq!(p.get::<i32>("count"), Some(0));
    assert_eq!(p.get_at_as::<f32>("band.hue"), Some(90.0));
    assert_eq!(p.get_at_as::<f32>("stops.2"), Some(0.25));
    assert_eq!(p.get::<prism_core::params::Curve>("curve").unwrap().points.len(), 3);
}

#[test]
fn a_bad_write_back_leaves_the_params_and_reports() {
    let cases = [
        ("p.nope = 1", "unknown param `nope`"),
        ("p.amount = 'x'", "amount: expected a number"),
        ("p.count = 1.5", "count: expected an integer"),
        ("p.mode = 'other'", "not one of as_shot, custom"),
        ("p.center = { x = 1 }", "center.y: expected a number"),
        ("p.center.z = 1", "center: unknown field `z`"),
        ("p.mask = 'other'", "read-only"),
        ("p.stops[5] = 1", "no holes"),
        ("p.amount = 0/0", "finite"),
    ];
    for (i, (body, want)) in cases.iter().enumerate() {
        let id = format!("t.write{i}");
        let def = tool(&id, &format!("return {{ drag = function(p) {body} end }}")).unwrap();
        let mut p = def.default_params();
        let before = p.clone();
        (def.callbacks.drag.as_ref().unwrap())(&mut p, &ctx(), "x", Pt::new(0.0, 0.0));
        assert_eq!(p, before, "{body}");
        let errs = errors_of(&id);
        assert!(errs.len() == 1 && errs[0].contains(want), "{body}: {errs:?}");
    }
}

#[test]
fn geometry_handles_and_strokes_convert() {
    let def = tool(
        "t.geo",
        r#"
        return {
          inverse = function(p, ctx, pt) return { x = pt.x * 2, y = pt.y + ctx.scale } end,
          bounds = function(p, ctx, r) return { x0 = r.x0, y0 = r.y0, x1 = r.x1 / 2, y1 = r.y1 } end,
          handles = function(p, ctx)
            return {
              { id = "c", at = p.center, shape = "point" },
              { id = "l", at = p.center, shape = { line = { x = 1, y = 1 } } },
              { id = "e", at = p.center, shape = { ellipse = { rx = 0.1, ry = 0.2, angle = 30 } } },
              { id = "r", at = p.center, shape = { rect = p.box } },
            }
          end,
          stroke = function(p, ctx, ev)
            if ev.phase == "begin" then p.center = ev.at; p.amount = ev.pressure end
          end,
          identity = function(p) return p.on == false end,
          bake_size = function(p, ctx) return 512 end,
        }
        "#,
    )
    .unwrap();
    let (cb, p) = (&def.callbacks, def.default_params());
    assert_eq!((cb.inverse.as_ref().unwrap())(&p, &ctx(), Pt::new(0.25, 0.1)), Pt::new(0.5, 0.6));
    let r = Rect::from_size(1.0, 0.5);
    assert_eq!((cb.bounds.as_ref().unwrap())(&p, &ctx(), r), Rect::from_size(0.5, 0.5));
    let h = (cb.handles.as_ref().unwrap())(&p, &ctx());
    let shapes: Vec<_> = h.iter().map(|h| h.shape.clone()).collect();
    assert_eq!(
        shapes,
        [
            HandleShape::Point,
            HandleShape::Line(Pt::new(1.0, 1.0)),
            HandleShape::Ellipse { rx: 0.1, ry: 0.2, angle: 30.0 },
            HandleShape::Rect(Rect::from_size(1.0, 0.5)),
        ]
    );
    assert_eq!(h[0].at, Pt::new(0.5, 0.25));
    let mut q = p.clone();
    let ev = StrokeEvent {
        phase: Phase::Begin,
        at: Pt::new(0.7, 0.1),
        pressure: 0.5,
    };
    (cb.stroke.as_ref().unwrap())(&mut q, &ctx(), ev);
    assert_eq!((q.get::<Pt>("center"), q.get::<f32>("amount")), (Some(Pt::new(0.7, 0.1)), Some(0.5)));
    assert!((cb.identity.as_ref().unwrap())(&p));
    assert_eq!((cb.bake_size.as_ref().unwrap())(&p, &ctx()), 512);
    assert!(cb.forward.is_none() && cb.drag.is_none());
    assert!(errors_of("t.geo").is_empty());
}

#[test]
fn on_change_gets_the_path() {
    let def = tool(
        "t.change",
        "return { on_change = function(p, ctx, path) if path == 'band.hue' then p.amount = p.band.hue / 360 end end }",
    )
    .unwrap();
    let mut p = def.default_params();
    def.apply_param(&mut p, &ctx(), &"band.hue".into(), ParamValue::Float(180.0)).unwrap();
    assert_eq!(p.get::<f32>("amount"), Some(0.5));
}

#[test]
fn migrate_returns_params_or_fails() {
    let def = tool(
        "t.migrate",
        r#"
        return {
          migrate = function(from, p)
            if from < 2 then
              p.mode = if p.erase then "custom" else "as_shot"
              p.erase = nil
              if p.broken then error("can't read v1") end
            end
            return p
          end,
        }
        "#,
    )
    .unwrap();
    let m = def.callbacks.migrate.as_ref().unwrap();
    let old = Params::default().with("erase", true).with("amount", 0.5f32);
    let new = m(1, old).unwrap();
    assert_eq!(new.get::<usize>("mode"), Some(1));
    assert_eq!(new.get::<f32>("amount"), Some(0.5));
    assert_eq!(new.get::<i32>("count"), Some(1), "missing keys take their defaults");
    let err = m(1, Params::default().with("broken", true)).unwrap_err();
    assert!(err.contains("migrate failed"), "{err}");
    assert!(errors_of("t.migrate")[0].contains("can't read v1"));
}

#[test]
fn a_runaway_hook_is_stopped_and_counts_as_absent() {
    let def = tool(
        "t.slow",
        r#"
        return {
          halo = function() while true do end end,
          handles = function() return { string.rep("x", 32 * 1024 * 1024) } end,
        }
        "#,
    )
    .unwrap();
    let p = def.default_params();
    let t = Instant::now();
    assert_eq!((def.callbacks.halo.as_ref().unwrap())(&p, &ctx()), 0);
    assert!(t.elapsed() < Duration::from_millis(500));
    assert!((def.callbacks.handles.as_ref().unwrap())(&p, &ctx()).is_empty());
    let errs = errors_of("t.slow");
    assert!(errs.len() == 1 && errs[0].contains("ran longer than 20 ms"), "{errs:?}");
    assert!(!hooks_off(&ToolId::new("t.slow")));
}

#[test]
fn five_errors_turn_a_tools_hooks_off() {
    let def = tool(
        "t.flaky",
        "local n = 0\nreturn { halo = function() n += 1; if n <= 5 then error('nope') end; return 3 end }",
    )
    .unwrap();
    let (halo, p) = (def.callbacks.halo.as_ref().unwrap(), def.default_params());
    for _ in 0..5 {
        assert_eq!(halo(&p, &ctx()), 0);
    }
    assert!(hooks_off(&ToolId::new("t.flaky")));
    // The script would succeed now, but stays off.
    assert_eq!(halo(&p, &ctx()), 0);
    let errs = errors_of("t.flaky");
    assert_eq!(errs.len(), 2, "the first error and the note: {errs:?}");
    assert!(errs[0].starts_with("tool.luau:2: nope"), "{errs:?}");
    assert!(errs[1].contains("turned off after 5 errors"), "{errs:?}");
}
