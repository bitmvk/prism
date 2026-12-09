use super::*;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::params::{ParamValue, Stroke, StrokePoint};
use prism_core::tool::{Ctx, HandleShape, Phase, Picked, StrokeEvent};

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
    let mut def = unattached(id, luau)?;
    attach(&mut def)?;
    Ok(def)
}

/// [`tool`] before its hooks are attached.
fn unattached(id: &str, luau: &str) -> Result<ToolDef, String> {
    unattached_with(id, luau, PARAMS)
}

/// [`unattached`] with `params` (`[[params]]` tables) for its params.
fn unattached_with(id: &str, luau: &str, params: &str) -> Result<ToolDef, String> {
    let toml = format!(
        "id = \"{id}\"\nversion = 2\nname = \"Test\"\nicon = \"i.svg\"\n\n[luau]\napi = 1\n\n\
         [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n{params}"
    );
    let luau = luau.to_string();
    let def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(toml.clone().into_bytes()),
        "i.svg" => Some(b"<svg/>".to_vec()),
        "s.wgsl" => Some(b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".to_vec()),
        "tool.luau" => Some(luau.clone().into_bytes()),
        _ => None,
    })
    .map_err(|e| e.to_string())?;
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
          assert(not pcall(function() ctx.frame.max = vector.one end), "ctx is read-only throughout")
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
            assert(typeof(p.tone) == "vector" and p.tone.y == prism.f32(0.2))
            assert(p.box.max == vector.create(1, 0.5) and #p.curve == 2 and p.curve[2].y == 1)
            assert(p.range.y > 0.79 and p.matrix[2][2] == 1 and p.model == "a")
            assert(#p.stops == 2 and p.band.on == true)
            assert(ctx.source_size == vector.create(4000, 3000) and ctx.frame.max.y == 0.75)
            assert(ctx.as_shot == nil)
            p.center = at
            p.tone = p.tone * 2
            -- `z` is 0 / 0 here: a point's `z` is ignored.
            p.box = { min = vector.create(0.1, 0.2), max = at / ctx.frame.max }
            p.mode = "custom"
            p.amount = 5          -- clamped to 1
            p.count = -3          -- clamped to 0
            p.band.hue = 90
            p.stops[3] = 0.25
            p.ramp = nil          -- back to its default
            table.insert(p.curve, 2, vector.create(0.5, 0.6))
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
    assert_eq!(p.get::<[f32; 3]>("tone"), Some([0.2, 0.4, 0.6]));
    let b = Rect::new(Pt::new(0.1, 0.2), Pt::new(0.3, 0.4 / 0.75));
    assert_eq!(p.get::<Rect>("box"), Some(b));
    assert_eq!(p.get::<usize>("mode"), Some(1));
    assert_eq!(p.get::<f32>("amount"), Some(1.0));
    assert_eq!(p.get::<i32>("count"), Some(0));
    assert_eq!(p.get_at_as::<f32>("band.hue"), Some(90.0));
    assert_eq!(p.get_at_as::<f32>("stops.2"), Some(0.25));
    assert_eq!(p.get::<prism_core::params::Curve>("curve").unwrap().points.len(), 3);
}

/// A hook body writing one stroke whose second point is `bad`.
fn stroke(bad: &str) -> String {
    format!(
        "p.strokes = {{ {{ points = {{ {{ at = vector.one, pressure = 1 }}, {bad} }}, \
         radius = 1, hardness = 1, flow = 1, erase = false }} }}"
    )
}

#[test]
fn a_bad_write_back_leaves_the_params_and_reports() {
    let cases = [
        ("p.nope = 1", "unknown param `nope`"),
        ("p.amount = 'x'", "amount: expected a number"),
        ("p.count = 1.5", "count: expected an integer"),
        ("p.mode = 'other'", "not one of as_shot, custom"),
        ("p.center = { x = 1, y = 1 }", "center: expected a vector, got table"),
        ("p.tone = vector.create(1, 0/0, 1)", "tone.y: expected a finite number"),
        ("p.box.mid = 1", "box: unknown field `mid`"),
        ("p.box = { min = 1 }", "box.min: expected a vector, got number"),
        ("p.mask = 'other'", "read-only"),
        ("p.stops[5] = 1", "no holes"),
        ("p.amount = 0/0", "finite"),
        // Stroke points are read in bulk; a bad one still gets the precise error.
        (&stroke("{ at = vector.zero }"), "strokes.0.points.1.pressure: expected a number"),
        (&stroke("{ at = vector.zero, pressure = 1, z = 1 }"), "strokes.0.points.1: unknown field `z`"),
        (&stroke("{ at = vector.zero, pressure = 1e39 }"), "strokes.0.points.1.pressure: 1000000000000000000000000000000000000000 is too large"),
        (&stroke("{ at = vector.create(0, 0/0), pressure = 1 }"), "strokes.0.points.1.at.y: expected a finite"),
        (&stroke("setmetatable({ at = vector.zero }, { __index = { pressure = 1 } })"), "pressure: expected a number"),
        ("p.strokes = { { points = { [2] = 1 }, radius = 1, hardness = 1, flow = 1, erase = false } }", "no holes"),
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

/// Read-only hooks share one cached params table per VM, kept up to date key by key. It is
/// read-only throughout, so a hook's writes can't reach the next call.
#[test]
fn read_only_hooks_get_a_frozen_up_to_date_table() {
    let def = tool(
        "t.cache",
        r#"
        local seen = nil
        return {
          halo = function(p)
            for _, write in {
              function() p.amount = 1 end,
              function() p.band.hue = 1 end,
              function() p.box.min = vector.zero end,
              function() table.insert(p.curve, vector.one) end,
              function() rawset(p, "amount", 1) end,
              function() setmetatable(p, {}) end,
            } do
              assert(not pcall(write), "p is read-only")
            end
            -- The same table each call: the cache.
            assert(seen == nil or seen == p)
            seen = p
            return math.round(p.amount * 100) + 1000 * p.count + (if p.model == nil then 5000 else 0)
          end,
          drag = function(p) p.amount = 0.25; p.band.hue = 3 end,
        }
        "#,
    )
    .unwrap();
    let (halo, drag) = (def.callbacks.halo.as_ref().unwrap(), def.callbacks.drag.as_ref().unwrap());
    let a = def.default_params().with("amount", 0.5f32);
    let mut b = a.clone().with("count", 3).with("amount", -0.1f32);
    b.0.remove("model");
    for _ in 0..2 {
        // Alternating between two instances' params, each call sees its own.
        assert_eq!(halo(&a, &ctx()), 1050, "{:?}", errors_of("t.cache"));
        assert_eq!(halo(&b, &ctx()), 7990, "{:?}", errors_of("t.cache"));
    }
    // A mutating hook changes its own table, not the cached one.
    let mut c = a.clone();
    drag(&mut c, &ctx(), "x", Pt::new(0.0, 0.0));
    assert_eq!(c.get::<f32>("amount"), Some(0.25));
    assert_eq!(halo(&a, &ctx()), 1050);
    assert_eq!(halo(&c, &ctx()), 1025);
    assert!(errors_of("t.cache").is_empty());
}

/// A VM keeps one read-only `ctx` table while the context is the same, and makes a new one
/// when anything in it changes: values, lens data or tool data.
#[test]
fn ctx_is_cached_until_it_changes() {
    let def = tool(
        "t.ctx_cache",
        r#"
        local last = nil
        return { halo = function(p, ctx)
          local same = ctx == last
          last = ctx
          return (if same then 1000 else 0) + math.round(ctx.scale * 100)
        end }
        "#,
    )
    .unwrap();
    let halo = def.callbacks.halo.as_ref().unwrap();
    let p = def.default_params();
    let a = ctx();
    let lens = std::sync::Arc::new(prism_core::io::LensInfo::default());
    let mut with_lens = a.clone();
    with_lens.lens = Some(lens.clone());
    let mut other_lens = a.clone();
    other_lens.lens = Some(std::sync::Arc::new(prism_core::io::LensInfo::default()));
    let mut with_data = a.clone();
    with_data.data = a.data.with(7u32);
    let scaled = Ctx::new(0.25, a.source_size, a.frame);
    let calls = [
        (&a, 50),
        (&a, 1050),
        (&scaled, 25),
        (&a, 50),
        (&with_lens, 50),
        (&with_lens.clone(), 1050),
        (&other_lens, 50),
        (&with_data, 50),
        (&with_data, 1050),
    ];
    for (i, (c, want)) in calls.into_iter().enumerate() {
        assert_eq!(halo(&p, c), want, "call {i}: {:?}", errors_of("t.ctx_cache"));
    }
}

#[test]
fn geometry_handles_and_strokes_convert() {
    let def = tool(
        "t.geo",
        r#"
        return {
          inverse = function(p, ctx, pt) return vector.create(pt.x * 2, pt.y + ctx.scale) end,
          bounds = function(p, ctx, r) return { min = r.min, max = r.max * vector.create(0.5, 1) } end,
          handles = function(p, ctx)
            return {
              { id = "c", at = p.center, shape = "point" },
              { id = "l", at = p.center, shape = { line = vector.one } },
              { id = "e", at = p.center, shape = { ellipse = vector.create(0.1, 0.2, 30) } },
              { id = "r", at = p.center, shape = { rect = p.box } },
            }
          end,
          stroke = function(p, ctx, ev)
            assert(p.strokes == nil and p.amount ~= nil, "the app owns the strokes")
            if ev.phase == "begin" then
              return { points = { { at = ev.at, pressure = ev.pressure } }, radius = p.amount, hardness = 1, flow = 1, erase = false }
            elseif ev.phase == "move" then
              return { at = ev.at * 2, pressure = 1 }
            end
            return nil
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
    // Each event adds what the hook returns: a stroke, a point to the last one, or nothing.
    let mut q = p.clone();
    let stroke = cb.stroke.as_ref().unwrap();
    let ev = |phase, x: f32| StrokeEvent { phase, at: Pt::new(x, 0.1), pressure: 0.5 };
    stroke(&mut q, &ctx(), ev(Phase::Move, 0.1));
    assert_eq!(q, p, "a move before any stroke adds nothing");
    for (phase, x) in [(Phase::Begin, 0.7), (Phase::Move, 0.2), (Phase::End, 0.3), (Phase::Begin, 0.4)] {
        stroke(&mut q, &ctx(), ev(phase, x));
    }
    let strokes = q.get::<Vec<prism_core::params::Stroke>>("strokes").unwrap();
    let amount = p.get::<f32>("amount").unwrap();
    let point = |x: f32, y: f32, pressure: f32| prism_core::params::StrokePoint { at: Pt::new(x, y), pressure };
    assert_eq!(strokes.len(), 2);
    assert_eq!(strokes[0].points, [point(0.7, 0.1, 0.5), point(0.4, 0.2, 1.0)]);
    assert_eq!((strokes[0].radius, strokes[1].points.len()), (amount, 1));
    assert_eq!(q.0.len(), p.0.len(), "nothing else changes");
    assert!((cb.identity.as_ref().unwrap())(&p));
    assert_eq!((cb.bake_size.as_ref().unwrap())(&p, &ctx()), 512);
    assert!(cb.forward.is_none() && cb.drag.is_none());
    assert!(errors_of("t.geo").is_empty());
}

/// `stroke` returns a stroke, a point or nil; anything else is an error that adds nothing,
/// and a tool needs exactly one `strokes` param for it.
#[test]
fn a_bad_stroke_result_adds_nothing() {
    let cases = [
        ("1", "expected a stroke, a point or nil, got number"),
        ("{ at = vector.one }", "stroke.pressure: expected a number"),
        ("{ at = vector.one, pressure = 1, z = 1 }", "unknown field `z`"),
        ("{ points = {}, radius = 1 }", "stroke.hardness: expected a number"),
    ];
    for (i, (ret, want)) in cases.iter().enumerate() {
        let id = format!("t.stroke{i}");
        let def = tool(&id, &format!("return {{ stroke = function(p, ctx, ev) return {ret} end }}")).unwrap();
        let mut p = def.default_params();
        let before = p.clone();
        let ev = StrokeEvent { phase: Phase::Begin, at: Pt::new(0.0, 0.0), pressure: 1.0 };
        (def.callbacks.stroke.as_ref().unwrap())(&mut p, &ctx(), ev);
        assert_eq!(p, before, "{ret}");
        let errs = errors_of(&id);
        assert!(errs.len() == 1 && errs[0].contains(want), "{ret}: {errs:?}");
    }
    let luau = "return { stroke = function() return nil end }";
    let none = PARAMS.replace("kind = \"strokes\"", "kind = { text = { default = \"\" } }");
    let two = format!("{PARAMS}\n[[params]]\nkey = \"more\"\nlabel = \"More\"\nkind = \"strokes\"\n");
    for params in [none, two] {
        let e = attach(&mut unattached_with("t.strokes", luau, &params).unwrap()).unwrap_err();
        assert!(e.contains("`stroke` needs exactly one `strokes` param"), "{e}");
    }
}

/// `lens_warp` names the parts of the source's warp to apply; a missing part is off, and a
/// failing hook applies none.
#[test]
fn lens_warp_names_the_parts() {
    use prism_core::tool::LensWarpParts;
    let def = tool(
        "t.warp",
        "return { lens_warp = function(p) if p.amount > 0.9 then return 1 end return { distortion = p.on } end }",
    )
    .unwrap();
    let f = def.callbacks.lens_warp.as_ref().unwrap();
    let p = def.default_params();
    let parts = |distortion| LensWarpParts { distortion, chromatic_aberration: false };
    assert_eq!(f(&p.clone().with("on", true)), parts(true));
    assert_eq!(f(&p.clone().with("on", false)), parts(false));
    assert!(errors_of("t.warp").is_empty());
    assert_eq!(f(&p.with("amount", 1.0f32)), LensWarpParts::default());
    assert!(errors_of("t.warp")[0].contains("lens_warp: expected a table"));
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

/// `on_change` runs once per edit, so it gets [`ON_CHANGE_TIME`] rather than [`HOOK_TIME`];
/// `drag`, the other hook that changes `p`, keeps [`HOOK_TIME`].
#[test]
fn on_change_has_a_longer_limit() {
    let spin = "function(p) if p.amount > 0.5 then while true do end end end";
    let def = tool("t.change_slow", &format!("return {{ on_change = {spin}, drag = {spin} }}")).unwrap();
    let mut p = def.default_params();
    let t = Instant::now();
    def.apply_param(&mut p, &ctx(), &"amount".into(), ParamValue::Float(1.0)).unwrap();
    let spent = t.elapsed();
    let errs = errors_of("t.change_slow");
    assert!(errs.len() == 1 && errs[0].contains("ran longer than 100 ms"), "{errs:?}");
    assert!(spent >= ON_CHANGE_TIME && spent < ON_CHANGE_TIME * 5, "{spent:?}");
    let t = Instant::now();
    (def.callbacks.drag.as_ref().unwrap())(&mut p, &ctx(), "x", Pt::new(0.0, 0.0));
    let spent = t.elapsed();
    assert!(spent >= HOOK_TIME && spent < ON_CHANGE_TIME, "{spent:?}");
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

/// Compiled at optimisation level 2, a helper gets inlined into its caller, and its errors
/// still name the line they are on.
#[test]
fn errors_name_the_authors_line_at_o2() {
    let src = "local function check(x)\n\
                 if x > 1 then\n\
                   error('too big')\n\
                 end\n\
                 return x\n\
               end\n\
               local function grow(v)\n\
                 return v * nil\n\
               end\n\
               return {\n\
                 halo = function(p) return check(p.count + 1) end,\n\
                 handles = function(p) return grow(p.center) end,\n\
               }";
    let def = tool("t.lines", src).unwrap();
    assert_eq!((def.callbacks.halo.as_ref().unwrap())(&def.default_params(), &ctx()), 0);
    let errs = errors_of("t.lines");
    assert!(errs.len() == 1 && errs[0].starts_with("tool.luau:3: too big"), "{errs:?}");
    let def = tool("t.lines2", src).unwrap();
    assert!((def.callbacks.handles.as_ref().unwrap())(&def.default_params(), &ctx()).is_empty());
    let errs = errors_of("t.lines2");
    assert!(errs.len() == 1 && errs[0].starts_with("tool.luau:8: attempt to perform arithmetic"), "{errs:?}");
}

/// Native code still checks the interrupt at loop back edges: an arithmetic loop that never
/// calls anything stops at the hook limit, the bake limit and on cancel.
#[test]
fn native_loops_still_stop() {
    assert!(native_code(), "the test machine runs native code (x86-64 with AVX, or arm64)");
    let spin = "local x = 0\nfor i = 1, math.huge do x = (x + i * 0.5) % 7 end\nreturn x";
    let def = tool("t.native", &format!("return {{ halo = function() {spin} end }}")).unwrap();
    let t = Instant::now();
    assert_eq!((def.callbacks.halo.as_ref().unwrap())(&def.default_params(), &ctx()), 0);
    assert!(t.elapsed() < Duration::from_millis(500));
    let errs = errors_of("t.native");
    assert!(errs.len() == 1 && errs[0].contains("ran longer than 20 ms"), "{errs:?}");

    let src = format!("return {{ bake = function() {spin} end }}");
    let def = limited("t.native_bake", &src, None, Duration::from_millis(100), BAKE_BUFFERS);
    let t = Instant::now();
    let e = bake(&def).unwrap_err();
    assert!(e.contains("ran longer than 100 ms") && t.elapsed() < Duration::from_secs(2), "{e}");

    let def = limited("t.native_cancel", &src, None, BAKE_TIME, BAKE_BUFFERS);
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: cancel.clone(),
    };
    let stop = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let t = Instant::now();
    let e = pollster::block_on((def.callbacks.bake.as_ref().unwrap())(cx)).unwrap_err();
    stop.join().unwrap();
    assert!(e.contains("cancelled") && t.elapsed() < Duration::from_secs(2), "{e}");
}

/// Each thread calling a tool's hooks gets its own VM (its own top-level state), made on
/// its first call, up to `MAX_VMS`; past that, threads share the idle ones.
#[test]
fn each_thread_gets_its_own_vm_up_to_the_cap() {
    let def = tool("t.threads", "local calls = 0\nreturn { halo = function() calls += 1; return calls end }").unwrap();
    let halo = def.callbacks.halo.clone().unwrap();
    let p = def.default_params();
    let call = || halo(&p, &ctx());
    assert_eq!((call(), call(), call()), (1, 2, 3), "this thread keeps its VM");
    // New threads, one after another: the first `MAX_VMS - 1` get new VMs (this thread has
    // one), later ones reuse an idle one.
    let firsts: Vec<u32> = (0..2 * MAX_VMS).map(|_| std::thread::scope(|s| s.spawn(call).join().unwrap())).collect();
    assert_eq!(firsts.iter().filter(|n| **n == 1).count(), MAX_VMS - 1, "{firsts:?}");
    assert_eq!(call(), 4, "this thread still gets its own VM back");
    // Many threads at once: they wait for a free VM rather than fail.
    std::thread::scope(|s| {
        for _ in 0..3 * MAX_VMS {
            s.spawn(|| (0..50).for_each(|_| assert!(call() > 0)));
        }
    });
    assert!(errors_of("t.threads").is_empty());
}

/// Error counts are per tool, whichever VM the errors happened in.
#[test]
fn errors_count_per_tool_across_vms() {
    let def = tool("t.vms_off", "return { halo = function() error('nope') end }").unwrap();
    let halo = def.callbacks.halo.clone().unwrap();
    let p = def.default_params();
    for _ in 0..MAX_ERRORS {
        std::thread::scope(|s| s.spawn(|| assert_eq!(halo(&p, &ctx()), 0)).join().unwrap());
    }
    assert!(hooks_off(&ToolId::new("t.vms_off")));
    assert_eq!(errors_of("t.vms_off").len(), 2, "the first error and the note");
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

// ── bake ────────────────────────────────────────────────────────────

use prism_core::color::WorkingSpace;
use prism_core::tool::{BakeCtx, BlobData, CpuImage};

/// A 4×2 input whose pixel (x, y) is `(x / 4, y / 2, 0.5, 1)`.
fn input() -> CpuImage {
    let size = Size::new(4, 2);
    let data = (0..2)
        .flat_map(|y| (0..4).map(move |x| [x as f32 / 4.0, y as f32 / 2.0, 0.5, 1.0]))
        .collect();
    CpuImage { size, data }
}

/// Runs `def`'s bake on [`input`] at its default params.
fn bake(def: &ToolDef) -> Result<Vec<(String, prism_core::tool::Blob)>, String> {
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: Default::default(),
    };
    pollster::block_on((def.callbacks.bake.as_ref().expect("a bake"))(cx))
}

/// [`tool`] with `ml` as its models and its bake VM limited to `time` and `buffers`.
fn limited(id: &str, luau: &str, ml: Option<Arc<dyn Ml>>, time: Duration, buffers: usize) -> ToolDef {
    let mut def = unattached(id, luau).unwrap();
    let limits = Limits {
        time,
        buffers,
        ..BAKE_LIMITS
    };
    attach_limited(&mut def, App { ml: Arc::new(move |_| ml.clone()), ..App::default() }, limits).unwrap();
    def
}

/// Stand-in models: the subject is where red is at least a half; matting returns the coarse
/// mask's mean everywhere. Each call sleeps `delay` first.
struct FakeMl {
    delay: Duration,
}

impl Ml for FakeMl {
    fn models(&self, kind: MlKind) -> Vec<String> {
        match kind {
            MlKind::Subject => vec!["fake.subject".into()],
            MlKind::Matting => vec!["fake.matting".into()],
        }
    }

    fn subject(&self, image: &CpuImage, _: &WorkingSpace, q: MlQuality, model: Option<&str>) -> Result<Vec<f32>, String> {
        std::thread::sleep(self.delay);
        if model.is_some_and(|m| m != "fake.subject") {
            return Err(format!("subject model `{}` is not installed", model.unwrap()));
        }
        assert_eq!(q, MlQuality::Best, "best is the default");
        Ok(image.data.iter().map(|p| (p[0] >= 0.5) as u32 as f32).collect())
    }

    fn matting(&self, image: &CpuImage, _: &WorkingSpace, _: Size, coarse: &[f32], _: Option<&str>) -> Result<Vec<f32>, String> {
        std::thread::sleep(self.delay);
        let mean = coarse.iter().sum::<f32>() / coarse.len() as f32;
        Ok(vec![mean; image.data.len()])
    }

    /// A 2×1 mask: the quality's index, then the image's width.
    fn refined(&self, image: &CpuImage, _: &WorkingSpace, q: MlQuality, model: Option<&str>) -> Result<(Size, Vec<f32>), String> {
        self.input_size(q, model, true).ok_or("not installed")?;
        Ok((Size::new(2, 1), vec![q as u32 as f32 / 2.0, image.size.w as f32 / 8.0]))
    }

    /// 256, 512 or 1024 px by quality, twice that refined.
    fn input_size(&self, q: MlQuality, model: Option<&str>, refine: bool) -> Option<u32> {
        let size = [256, 512, 1024][q as usize] * if refine { 2 } else { 1 };
        model.is_none_or(|m| m == "fake.subject").then_some(size)
    }
}

/// `prism.ml.subject` with `refine` gives the app's refined mask at its own size;
/// `prism.ml.input_size` says what input it wants, in `bake_size` too.
#[test]
fn ml_refines_and_says_its_input_size() {
    let fake: Arc<dyn Ml> = Arc::new(FakeMl { delay: Duration::ZERO });
    let def = limited(
        "t.refine",
        r#"
        local hooks = {}
        function hooks.bake_size(p, ctx)
          return prism.ml.input_size({ quality = "balanced", refine = true }) + (prism.ml.input_size({ model = "x" }) or 1)
        end
        function hooks.bake(input, p, ctx)
          local m = assert(prism.ml.subject(input, { quality = "fast", refine = true }))
          local w, h = m:size()
          assert(w == 2 and h == 1, "the refined mask keeps its size")
          assert(m:get(0, 0) == 0 and m:get(1, 0) == 0.5, tostring(m:get(1, 0)))
          local none, why = prism.ml.subject(input, { model = "x", refine = true })
          assert(none == nil and why == "not installed", why)
          local ok, e = pcall(prism.ml.input_size, { quality = "great" })
          assert(not ok and tostring(e):find("quality must be"), e)
          return { mask = m }
        end
        return hooks
        "#,
        Some(fake),
        BAKE_TIME,
        BAKE_BUFFERS,
    );
    assert_eq!((def.callbacks.bake_size.as_ref().unwrap())(&def.default_params(), &ctx()), 1025);
    let blobs = bake(&def).unwrap();
    assert_eq!((blobs[0].1.width, blobs[0].1.height), (2, 1));
    assert!(errors_of("t.refine").is_empty());
}

#[test]
fn bake_returns_its_images_as_the_tools_blobs() {
    let def = tool(
        "t.bake",
        r#"
        return { bake = function(input, p, ctx)
          local w, h = input:size()
          assert(w == 4 and h == 2 and input:channels() == 4)
          assert(ctx.scale == 0.5 and p.model == "a")
          local r, g, b, a = input:get(3, 1)
          assert(r == 0.75 and g == 0.5 and b == 0.5 and a == 1)
          local out = prism.blob(w, h, 1)
          for y, row in input:rows() do
            for x = 0, w - 1 do
              out:set(x, y, buffer.readf32(row, (x * 4 + 0) * 4))
            end
          end
          assert(not pcall(function() input:get(4, 0) end), "outside the image")
          return { mask = out }
        end }
        "#,
    )
    .unwrap();
    let blobs = bake(&def).unwrap();
    assert_eq!(blobs.len(), 1);
    let (name, b) = &blobs[0];
    assert_eq!((name.as_str(), b.width, b.height, b.channels), ("mask", 4, 2, 1));
    // u8 by default: x / 4 quantised to 1/255.
    assert_eq!(b.data, BlobData::U8(vec![0, 64, 128, 191, 0, 64, 128, 191]));
}

#[test]
fn bake_images_keep_their_format_and_the_helpers_work() {
    let def = tool(
        "t.helpers",
        r##"
        return { bake = function(input)
          local f = prism.blob(2, 1, 2, "f32")
          f:set(0, 0, -1, 2)
          f:set(1, 0, 3, 4)
          assert(select("#", f:get(1, 0)) == 2)
          -- Rows round-trip through set_row.
          local copy = prism.blob(2, 1, 2, "f32")
          for y, row in f:rows() do copy:set_row(y, row) end
          assert(copy:get(1, 0) == 3)
          -- Resize to the mean, blur keeps a flat image.
          local small = prism.resize(input, 1, 1)
          local r, g = small:get(0, 0)
          assert(math.abs(r - 0.375) < 1e-6 and math.abs(g - 0.25) < 1e-6, r .. " " .. g)
          local flat = prism.blur(prism.resize(small, 5, 5), 2)
          assert(math.abs(flat:get(2, 2) - 0.375) < 1e-6)
          -- Histogram of red: 0, 0.25, 0.5, 0.75 twice each, in 4 bins.
          local h = prism.histogram(input, 1, 4)
          assert(#h == 4 and h[1] == 2 and h[2] == 2 and h[3] == 2 and h[4] == 2)
          local l = prism.histogram(input, "luma")
          assert(#l == 256)
          return { mask = copy }
        end }
        "##,
    )
    .unwrap();
    let blobs = bake(&def).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(blobs[0].1.channels, 2);
    assert_eq!(blobs[0].1.data, BlobData::F32(vec![-1.0, 2.0, 3.0, 4.0]));
}

#[test]
fn bake_results_must_be_images_of_blob_params() {
    let cases = [
        ("return 1", "expected a table of images"),
        ("return { amount = prism.blob(1, 1, 1) }", "`amount` is not a blob param"),
        ("return { mask = 1 }", "`mask` must be an image"),
        ("return { mask = prism.blob(1, 1, 5) }", "channels must be"),
        ("return { mask = prism.blob(0, 1, 1) }", "tool.luau:2: width must be"),
        ("error('nope')", "tool.luau:2: nope"),
    ];
    for (body, want) in cases {
        let src = format!("return {{ bake = function(input)\n{body}\nend }}");
        let def = tool("t.bad_bake", &src).unwrap();
        let e = bake(&def).unwrap_err();
        assert!(e.contains(want), "{body}: {e}");
    }
    assert!(errors_of("t.bad_bake").is_empty(), "bake errors go to the caller");
}

#[test]
fn bake_functions_work_only_in_bake() {
    let def = tool(
        "t.outside",
        r#"
        local ok, e = pcall(prism.blob, 1, 1, 1)
        assert(not ok and tostring(e):find("prism.blob is only available in probe and bake"), e)
        return {
          halo = function()
            local ok, e = pcall(prism.ml.subject, nil)
            assert(not ok and tostring(e):find("prism.ml.subject is only available in bake"), e)
            ok, e = pcall(prism.ml.models, "subject")
            assert(not ok and tostring(e):find("only available in bake"), e)
            return 1
          end,
          bake = function(input) return {} end,
        }
        "#,
    )
    .unwrap();
    assert_eq!((def.callbacks.halo.as_ref().unwrap())(&def.default_params(), &ctx()), 1, "{:?}", errors_of("t.outside"));
    assert_eq!(bake(&def).unwrap(), vec![]);
}

#[test]
fn ml_without_models_returns_nil_and_why() {
    let def = tool(
        "t.no_ml",
        r#"
        return { bake = function(input)
          assert(#prism.ml.models("subject") == 0 and #prism.ml.models("matting") == 0)
          local m, e = prism.ml.subject(input)
          assert(m == nil and e == "no subject model installed", e)
          m, e = prism.ml.matting(input, prism.blob(4, 2, 1))
          assert(m == nil and e == "no matting model installed", e)
          assert(not pcall(prism.ml.models, "depth"), "unknown kinds fail")
          return {}
        end }
        "#,
    )
    .unwrap();
    bake(&def).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn ml_runs_the_models_at_the_images_size() {
    let ml: Arc<dyn Ml> = Arc::new(FakeMl { delay: Duration::ZERO });
    let def = limited(
        "t.ml",
        r#"
        return { bake = function(input)
          local ids = prism.ml.models("subject")
          assert(#ids == 1 and ids[1] == "fake.subject")
          local m = assert(prism.ml.subject(input))
          assert(m:channels() == 1 and select(1, m:size()) == 4)
          local none, e = prism.ml.subject(input, { model = "other" })
          assert(none == nil and e:find("not installed"), e)
          assert(not pcall(prism.ml.subject, input, { quality = "huge" }))
          assert(not pcall(prism.ml.subject, input, { colour = 1 }))
          assert(not pcall(prism.ml.subject, prism.blob(4, 2, 1)), "needs RGBA")
          local refined = assert(prism.ml.matting(input, m, { model = "fake.matting" }))
          assert(refined:get(0, 0) == 0.5)
          return { mask = m }
        end }
        "#,
        Some(ml),
        BAKE_TIME,
        BAKE_BUFFERS,
    );
    let blobs = bake(&def).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(blobs[0].1.data, BlobData::U8(vec![0, 0, 255, 255, 0, 0, 255, 255]));
}

#[test]
fn host_calls_dont_count_toward_the_bake_time() {
    // Each model call sleeps 3 times the bake's limit; Luau itself is quick.
    let limit = Duration::from_millis(100);
    let ml: Arc<dyn Ml> = Arc::new(FakeMl { delay: 3 * limit });
    let def = limited(
        "t.clock",
        r#"
        return { bake = function(input)
          local m = assert(prism.ml.subject(input))
          m = assert(prism.ml.matting(input, m))
          return { mask = m }
        end }
        "#,
        Some(ml.clone()),
        limit,
        BAKE_BUFFERS,
    );
    bake(&def).unwrap_or_else(|e| panic!("{e}"));
    // Luau time still counts, before and after a host call.
    let slow = limited(
        "t.clock_slow",
        r#"
        return { bake = function(input)
          prism.ml.subject(input)
          while true do end
        end }
        "#,
        Some(ml),
        limit,
        BAKE_BUFFERS,
    );
    let t = Instant::now();
    let e = bake(&slow).unwrap_err();
    assert!(e.contains("ran longer than 100 ms"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(2));
}

/// Setting the bake's `cancel` flag stops a running script at its next instruction.
#[test]
fn a_cancelled_bake_stops() {
    let def = limited(
        "t.cancel",
        "return { bake = function() while true do end end }",
        None,
        BAKE_TIME,
        BAKE_BUFFERS,
    );
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: cancel.clone(),
    };
    let flag = cancel.clone();
    let stop = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let t = Instant::now();
    let e = pollster::block_on((def.callbacks.bake.as_ref().unwrap())(cx)).unwrap_err();
    stop.join().unwrap();
    assert!(e.contains("cancelled"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(2), "well before the 30 s limit");
}

#[test]
fn bake_limits_stop_runaway_scripts() {
    let def = limited(
        "t.bake_time",
        "return { bake = function() while true do end end }",
        None,
        Duration::from_millis(50),
        BAKE_BUFFERS,
    );
    assert!(bake(&def).unwrap_err().contains("ran longer than 50 ms"));
    // The bake VM's heap: 64 MB, above the hooks' 16.
    let heap = tool(
        "t.bake_heap",
        r#"return { bake = function()
          local s = string.rep("x", 32 * 1024 * 1024)
          local t = string.rep("y", 48 * 1024 * 1024)
          return {}
        end }"#,
    )
    .unwrap();
    let e = bake(&heap).unwrap_err();
    assert!(e.contains("used more than 64 MB of memory"), "{e}");
    // Images: 1 MB here, so two of 0.5 MB at a time. Dropped ones are collected when the
    // budget runs out, and each bake starts with the whole budget again.
    let budget = |id: &str, body: &str| {
        let src = format!("return {{ bake = function()\n{body}\nreturn {{}}\nend }}");
        limited(id, &src, None, BAKE_TIME, 1 << 20)
    };
    let dropped = budget("t.bake_dropped", "for i = 1, 20 do local b = prism.blob(256, 256, 2) end");
    for _ in 0..2 {
        bake(&dropped).unwrap_or_else(|e| panic!("{e}"));
    }
    let kept = budget("t.bake_kept", "local keep = {}\nfor i = 1, 3 do keep[i] = prism.blob(256, 256, 2) end");
    let e = bake(&kept).unwrap_err();
    assert!(e.contains("images would use more than 1 MB"), "{e}");
}

#[test]
fn a_bake_doesnt_hold_up_the_other_hooks() {
    // The bake runs in its own VM: halo answers while a bake is still running.
    let ml: Arc<dyn Ml> = Arc::new(FakeMl { delay: Duration::from_millis(300) });
    let def = limited(
        "t.parallel",
        r#"return {
          halo = function() return 2 end,
          bake = function(input) prism.ml.subject(input); return {} end,
        }"#,
        Some(ml),
        BAKE_TIME,
        BAKE_BUFFERS,
    );
    std::thread::scope(|s| {
        let running = s.spawn(|| bake(&def));
        std::thread::sleep(Duration::from_millis(50));
        let t = Instant::now();
        assert_eq!((def.callbacks.halo.as_ref().unwrap())(&def.default_params(), &ctx()), 2);
        assert!(t.elapsed() < Duration::from_millis(100));
        running.join().unwrap().unwrap();
    });
}


// ── probe ───────────────────────────────────────────────────────────

use prism_core::tool::ProbeValue;

/// The `model` text param.
fn text(p: &Params) -> String {
    match p.value("model") {
        Some(ParamValue::Text(s)) => s.clone(),
        v => panic!("model is {v:?}"),
    }
}

/// A probe context on `img` (the 0×0 one when the probe said it doesn't need it).
fn probe_ctx(img: CpuImage) -> ProbeCtx {
    ProbeCtx {
        input: img,
        working: WorkingSpace::default(),
        ctx: ctx(),
    }
}

fn no_image() -> CpuImage {
    CpuImage {
        size: Size::new(0, 0),
        data: Vec::new(),
    }
}

#[test]
fn probe_runs_on_the_frame_and_gives_stat_and_data() {
    let def = tool(
        "t.probe",
        r#"
        local hooks = {}
        function hooks.probe_needed(p, ctx) return p.on end
        function hooks.probe(p, ctx, img)
          if not img then return { 7 } end
          local w, h = img:size()
          local r = img:get(w - 1, h - 1)
          return { w, h, r, 0.1 }, { 1, 2, math.huge }
        end
        return hooks
        "#,
    )
    .unwrap();
    let fp = def.callbacks.frame_probe.as_ref().expect("probe becomes the frame probe");
    let p = def.default_params();
    let on = p.clone().with("on", true);
    assert!(!(fp.needed)(&p, &ctx()) && (fp.needed)(&on, &ctx()));
    let v = (fp.compute)(&p, &probe_ctx(no_image()));
    assert_eq!(v, ProbeValue { stat: [7.0, 0.0, 0.0, 0.0], data: vec![] });
    let v = (fp.compute)(&on, &probe_ctx(input()));
    assert_eq!(v.stat, [4.0, 2.0, 0.75, 0.1]);
    assert_eq!(v.data, [1.0, 2.0, f32::INFINITY], "numbers pass as they are");
    assert!(errors_of("t.probe").is_empty());
}

/// `probe` may make images and use the helpers (not `prism.ml`), and runs up to
/// [`PROBE_TIME`] rather than [`HOOK_TIME`].
#[test]
fn probe_has_the_image_helpers_and_a_longer_limit() {
    let def = tool(
        "t.probe_images",
        r#"
        local hooks = {}
        function hooks.probe(p, ctx, img)
          local ok, e = pcall(prism.ml.subject, img)
          assert(not ok and tostring(e):find("only available in bake"), e)
          local w, h = img:size()
          local red = prism.blob(w, h, 1, "f32")
          for y, row in img:rows() do
            local b = buffer.create(w * 4)
            for x = 0, w - 1 do
              buffer.writef32(b, x * 4, buffer.readf32(row, x * 16))
            end
            red:set_row(y, b)
          end
          local m = prism.min_filter(red, 1)
          if p.forever then
            while true do end
          end
          return { m:get(1, 0), m:get(3, 1), select('#', m:get(0, 0)), m:channels() }
        end
        return hooks
        "#,
    )
    .unwrap();
    let fp = def.callbacks.frame_probe.as_ref().unwrap();
    // Red is x / 4; the minimum over a 3×3 square is its leftmost column's.
    let v = (fp.compute)(&def.default_params(), &probe_ctx(input()));
    assert_eq!(v.stat, [0.0, 0.5, 1.0, 1.0], "{:?}", errors_of("t.probe_images"));
    let t = Instant::now();
    (fp.compute)(&def.default_params().with("forever", true), &probe_ctx(input()));
    let spent = t.elapsed();
    let errs = errors_of("t.probe_images");
    assert!(errs.len() == 1 && errs[0].contains("ran longer than 100 ms"), "{errs:?}");
    assert!(spent >= PROBE_TIME && spent < PROBE_TIME * 5, "{spent:?}");
}

#[test]
fn probe_without_probe_needed_always_gets_the_frame() {
    let def = tool("t.probe_always", "return { probe = function(p, ctx, img) return { if img then 1 else 0 } end }").unwrap();
    let fp = def.callbacks.frame_probe.as_ref().unwrap();
    assert!((fp.needed)(&def.default_params(), &ctx()));
    assert_eq!((fp.compute)(&def.default_params(), &probe_ctx(input())).stat[0], 1.0);
}

#[test]
fn a_bad_probe_counts_as_none() {
    for (i, (body, why)) in [
        ("return {}", "expected 1 to 4 numbers"),
        ("return { 1, 2, 3, 4, 5 }", "expected 1 to 4 numbers"),
        ("return { 1 }, { 'x' }", "probe data.0: expected a number"),
        ("return 1", "expected an array"),
        ("error('no')", "no"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("t.bad_probe{i}");
        let def = tool(&id, &format!("return {{ probe = function(p, ctx, img) {body} end }}")).unwrap();
        let fp = def.callbacks.frame_probe.as_ref().unwrap();
        assert_eq!((fp.compute)(&def.default_params(), &probe_ctx(input())), ProbeValue::default());
        let errs = errors_of(&id);
        assert!(errs.len() == 1 && errs[0].contains(why), "{body}: {errs:?}");
    }
    let e = tool("t.needed_alone", "return { probe_needed = function() return true end }").unwrap_err();
    assert!(e.contains("`probe_needed` without `probe`"), "{e}");
    let e = tool("t.frame_probe", "return { frame_probe = function() end }").unwrap_err();
    assert!(e.contains("it is `probe` in Luau"), "{e}");
}

// ── status and pick ─────────────────────────────────────────────────

#[test]
fn status_gets_the_probe_stat() {
    let def = tool(
        "t.status",
        r#"
        return { status = function(p, ctx, probe)
          if not probe then return if p.on then nil else "no probe" end
          if probe[4] == 1 then return 1 + true end
          if probe[4] == 2 then return 5 end
          return string.format("%g %g %g %g / %d", probe[1], probe[2], probe[3], probe[4], #probe)
        end }
        "#,
    )
    .unwrap();
    let status = def.callbacks.status.as_ref().expect("status is attached");
    let p = def.default_params();
    assert_eq!(status(&p, &ctx(), None).as_deref(), Some("no probe"));
    assert_eq!(status(&p.clone().with("on", true), &ctx(), None), None, "nil is no status");
    let v = ProbeValue { stat: [0.5, 2.0, 0.0, 0.0], data: vec![3.0, 4.0] };
    assert_eq!(status(&p, &ctx(), Some(&v)).as_deref(), Some("0.5 2 0 0 / 4"), "the stat, not the data");
    assert!(errors_of("t.status").is_empty());
    // An error, or something not a string, is no status.
    assert_eq!(status(&p, &ctx(), Some(&[0.0, 0.0, 0.0, 1.0].into())), None);
    assert_eq!(status(&p, &ctx(), Some(&[0.0, 0.0, 0.0, 2.0].into())), None);
    let e = errors_of("t.status");
    assert!(e.len() == 1 && e[0].contains("attempt to perform arithmetic"), "{e:?}");
}

#[test]
fn status_and_pick_have_the_hook_limit() {
    let def = tool(
        "t.slow_status",
        "return { status = function() while true do end end, pick = function() while true do end end }",
    )
    .unwrap();
    let p = def.default_params();
    let t = Instant::now();
    assert_eq!((def.callbacks.status.as_ref().unwrap())(&p, &ctx(), None), None);
    let spent = t.elapsed();
    assert!(spent >= HOOK_TIME && spent < PROBE_TIME, "{spent:?}");
    let t = Instant::now();
    assert_eq!((def.callbacks.pick.as_ref().unwrap())(&p, &ctx(), [0.2; 3], false), Picked::default());
    let spent = t.elapsed();
    assert!(spent >= HOOK_TIME && spent < PROBE_TIME, "{spent:?}");
    errors_of("t.slow_status");
}

#[test]
fn pick_returns_checked_params_or_a_message() {
    let def = tool(
        "t.pick",
        r#"
        return { pick = function(p, ctx, xyz, raw)
          if xyz.y < 0.01 then return nil, "Too dark to pick" end
          if xyz.y > 0.9 then return nil end
          if xyz.y > 0.8 then return { nope = 1 } end
          p.amount = xyz.x - xyz.z
          p.on = raw
          return p
        end }
        "#,
    )
    .unwrap();
    let pick = def.callbacks.pick.as_ref().expect("pick is attached");
    let p = def.default_params().with("count", 3);
    let r = pick(&p, &ctx(), [0.5, 0.3, 0.25], true);
    assert_eq!(r.message, None);
    let got = r.params.expect("params");
    assert_eq!(got.get::<f32>("amount"), Some(0.25));
    assert_eq!(got.get::<bool>("on"), Some(true));
    assert_eq!(got.get::<i32>("count"), Some(3), "the rest as they were");
    // Clamped like any write.
    let got = pick(&p, &ctx(), [5.0, 0.3, 0.0], false).params.unwrap();
    assert_eq!(got.get::<f32>("amount"), Some(1.0));
    assert_eq!(got.get::<bool>("on"), Some(false));
    assert_eq!(
        pick(&p, &ctx(), [0.5, 0.001, 0.5], false),
        Picked { params: None, message: Some("Too dark to pick".into()) }
    );
    assert_eq!(pick(&p, &ctx(), [0.5, 0.95, 0.5], false), Picked::default());
    assert!(errors_of("t.pick").is_empty());
    // Params that don't check out are a failure: nothing.
    assert_eq!(pick(&p, &ctx(), [0.5, 0.85, 0.5], false), Picked::default());
    let e = errors_of("t.pick");
    assert!(e.len() == 1 && e[0].contains("nope"), "{e:?}");
}

// ── lens data ───────────────────────────────────────────────────────

/// A tool whose `drag` writes what `ctx` holds under `id` into `p.model`.
const LENS_READER: &str = r#"
return { drag = function(p, ctx, id, at)
  local function show(v) return if v == nil then "nil" else tostring(v) end
  if id == "lens" then
    local l = ctx.lens
    p.model = if l then table.concat({ l.camera_make, l.camera_model, l.lens_make, l.lens_model,
      show(l.focal_length), show(l.f_number), show(l.crop_factor) }, "/") else "none"
  elseif id == "profile" then
    local pr = ctx.lens_profile
    p.model = if pr then pr.lens .. "/" .. pr.k.x .. "," .. pr.k.y .. "," .. pr.k.z .. "/" .. tostring(pr.imported) else "none"
  elseif id == "shading" then
    local s = ctx.shading
    if s then
      local g = s.grids[2]
      p.model = table.concat({ s.period.x, s.period.y, #s.grids, g.points.x, g.points.y, g.origin.x,
        g.spacing.y, #g.gains, g.gains[2] }, " ")
    else
      p.model = "none"
    end
  elseif id == "same" then
    p.model = tostring(rawequal(ctx.lens, ctx.lens))
  elseif id == "meta" then
    p.model = tostring(getmetatable(ctx))
  elseif id == "write" then
    ctx.lens.focal_length = 1
  end
end }
"#;

#[test]
fn ctx_lens_data_is_converted_once_on_first_read() {
    use prism_core::io::{GainGrid, GainMap, LensInfo};
    use std::sync::atomic::AtomicUsize;
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let app = App {
        lens_profile: Arc::new(move |ctx| {
            counted.fetch_add(1, Ordering::Relaxed);
            let lens = ctx.lens.as_ref()?;
            Some(LensProfile {
                lens: format!("{} lens", lens.camera_model),
                k: [-0.25, 0.5, 0.0],
                imported: true,
            })
        }),
        ..App::default()
    };
    let mut def = unattached("t.lens", LENS_READER).unwrap();
    attach_with(&mut def, app).unwrap();
    let drag = def.callbacks.drag.clone().unwrap();
    let read = |c: &Ctx, id: &str| {
        let mut p = def.default_params();
        drag(&mut p, c, id, Pt::new(0.0, 0.0));
        text(&p)
    };

    let plain = ctx();
    for id in ["lens", "profile", "shading"] {
        assert_eq!(read(&plain, id), "none", "{id}");
    }
    assert_eq!(lookups.load(Ordering::Relaxed), 0, "no lens, no lookup");

    let mut c = ctx();
    c.lens = Some(Arc::new(LensInfo {
        camera_make: "Make".into(),
        camera_model: "Cam".into(),
        lens_make: String::new(),
        lens_model: "50mm".into(),
        focal_length: Some(50.0),
        f_number: None,
        crop_factor: Some(1.5),
    }));
    let grid = |n: u32, g: f32| GainGrid {
        points: [n, 2],
        origin: [0.0, 0.0],
        spacing: [0.5, 1.0],
        gains: vec![g; n as usize * 2],
    };
    c.shading = Some(Arc::new(GainMap {
        period: [2, 1],
        grids: vec![grid(2, 1.0), grid(3, 1.5)],
    }));
    assert_eq!(read(&c, "lens"), "Make/Cam//50mm/50/nil/1.5");
    assert_eq!(read(&c, "profile"), "Cam lens/-0.25,0.5,0/true");
    assert_eq!(read(&c, "profile"), "Cam lens/-0.25,0.5,0/true");
    assert_eq!(lookups.load(Ordering::Relaxed), 1, "the lookup runs once per ctx");
    assert_eq!(read(&c, "shading"), "2 1 2 3 2 0 1 6 1.5");
    assert_eq!(read(&c, "same"), "true", "a field once read is kept");
    assert_eq!(read(&c, "meta"), "false", "the metatable is hidden");
    read(&c, "write");
    let errs = errors_of("t.lens");
    assert!(errs.len() == 1 && errs[0].contains("readonly"), "{errs:?}");
}

/// The `ctx.lens_profile` lookup is host work, like a bake's helpers: a slow one (the first
/// loads the app's lens database) doesn't count toward the hook's time limit.
#[test]
fn a_slow_lens_profile_lookup_is_not_timed() {
    use prism_core::io::LensInfo;
    let app = App {
        lens_profile: Arc::new(|_| {
            std::thread::sleep(HOOK_TIME * 2);
            Some(LensProfile { lens: "Slow".into(), k: [-0.25, 0.0, 0.0], imported: false })
        }),
        ..App::default()
    };
    // The loop after the read reaches the interrupt's clock check (every 256th tick), as
    // RAW Vignette's does.
    let src = r#"return { drag = function(p, ctx)
      local pr = ctx.lens_profile
      local n = 0
      for i = 1, 10000 do n += i end
      p.model = if pr then pr.lens .. "/" .. pr.k.x .. "/" .. n else "none"
    end }"#;
    let mut def = unattached("t.lens_slow", src).unwrap();
    attach_with(&mut def, app).unwrap();
    let mut c = ctx();
    c.lens = Some(Arc::new(LensInfo { lens_model: "50mm".into(), ..LensInfo::default() }));
    let mut p = def.default_params();
    (def.callbacks.drag.as_ref().unwrap())(&mut p, &c, "profile", Pt::new(0.0, 0.0));
    assert_eq!(text(&p), "Slow/-0.25/50005000", "{:?}", errors_of("t.lens_slow"));
    assert!(errors_of("t.lens_slow").is_empty());
}

// ── maths ───────────────────────────────────────────────────────────

#[test]
fn maths_primitives_give_the_apps_answers() {
    use prism_core::color::{Cct, Chromaticity, bradford};
    use prism_core::geom::Mat3;
    let def = tool(
        "t.maths",
        r#"
        local A = { { 2, 1, 0.5 }, { -1, 3, 0.25 }, { 0.5, 0.125, 4 } }
        local B = { { 0.3, -1, 2 }, { 1, 0.5, 0 }, { 0, 2, 1.5 } }
        return { drag = function(p, ctx, id, at)
          if id == "mul" then p.matrix = prism.mat3_mul(A, B)
          elseif id == "inverse" then p.matrix = prism.mat3_inverse(A)
          elseif id == "singular" then p.on = prism.mat3_inverse({ { 1, 2, 3 }, { 2, 4, 6 }, { 0, 0, 1 } }) == nil
            and prism.solve3({ { 1, 2, 3 }, { 2, 4, 6 }, { 0, 0, 1 } }, { 1, 2, 3 }) == nil
          elseif id == "solve" then p.matrix = { prism.solve3(A, { 1, -2, 0.5 }), { 0, 0, 0 }, { 0, 0, 0 } }
          elseif id == "bradford" then
            local x, y = prism.cct_to_xy(3200, 12)
            p.matrix = prism.bradford(x, y, 0.3127, 0.329)
          elseif id == "cct" then
            local x, y = prism.cct_to_xy(4300, -6)
            local k, t = prism.xy_to_cct(x, y)
            p.matrix = { { x, y, 0 }, { k, t, 0 }, { 0, 0, 0 } }
          else
            -- "bad <name>": calls prism.<name> with bad arguments.
            local ok, e = pcall(prism[string.sub(id, 5)], table.unpack(at.x == 1 and { { { 1, 2 } } }
              or at.x == 2 and { { { 1, 0 / 0, 0 }, { 0, 1, 0 }, { 0, 0, 1 } } }
              or { 0.3, 0, 0.3, 0.3 }))
            p.model = if ok then "ok" else tostring(e)
          end
        end }
        "#,
    )
    .unwrap();
    let drag = def.callbacks.drag.clone().unwrap();
    let run = |id: &str, x: f32| {
        let mut p = def.default_params();
        drag(&mut p, &ctx(), id, Pt::new(x, 0.0));
        p
    };
    let m = |id: &str| run(id, 0.0).get::<Mat3>("matrix").unwrap();
    let a = Mat3([[2.0, 1.0, 0.5], [-1.0, 3.0, 0.25], [0.5, 0.125, 4.0]]);
    let b = Mat3([[0.3, -1.0, 2.0], [1.0, 0.5, 0.0], [0.0, 2.0, 1.5]]);
    assert_eq!(m("mul"), a.mul(&b));
    assert_eq!(m("inverse"), a.inverse().unwrap());
    assert_eq!(m("solve").0[0], a.solve([1.0, -2.0, 0.5]).unwrap());
    assert_eq!(run("singular", 0.0).get::<bool>("on"), Some(true));
    let w = Cct { kelvin: 3200.0, tint: 12.0 }.xy();
    assert_eq!(m("bradford"), bradford(w, Chromaticity::new(0.3127, 0.329)));
    let xy = Cct { kelvin: 4300.0, tint: -6.0 }.xy();
    let back = Cct::from_xy(xy).unwrap();
    assert_eq!(m("cct").0[..2], [[xy.x, xy.y, 0.0], [back.kelvin, back.tint, 0.0]]);
    let why = |id: &str, x: f32| text(&run(id, x));
    assert!(why("bad mat3_mul", 1.0).contains("a must be a matrix (3 rows of 3 numbers)"));
    assert!(why("bad mat3_inverse", 2.0).contains("m row 1 must be a finite number"));
    let w = why("bad bradford", 3.0);
    assert!(w.contains("from: y must be above 0"), "{w}");
    assert!(errors_of("t.maths").is_empty());
}

/// HOST_TYPES names every type `prism.d.luau` exports, so no annotation falls back to the
/// compiler's userdata guess (which kept table-typed hooks out of native code).
#[test]
fn host_types_follow_prism_d_luau() {
    let declared: Vec<&str> = include_str!("../../../docs/formats/prism.d.luau")
        .lines()
        .filter_map(|l| l.strip_prefix("export type "))
        .map(|l| l.split([' ', '<']).next().unwrap())
        .collect();
    let host: Vec<&str> =
        HOST_TYPES.split("type ").skip(1).map(|t| t.split([' ', '<']).next().unwrap()).collect();
    assert_eq!(host, declared);
}
