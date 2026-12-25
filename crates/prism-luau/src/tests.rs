use super::*;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::host::{
    MattingChoice, MattingStage, Ml, MlChoice, MlKind, MlMask, MlRequest, MlSetting,
    MlSettingValue, MlSettings,
};
use prism_core::param_path;
use prism_core::params::{HueZones, HueZonesShape, ParamValue, ParamWrites, Stroke, StrokePoint};
use prism_core::tool::{
    Ctx, HandleShape, Hook, HookOutcome, HostCapability, Phase, Picked, StrokeEvent,
};

const PARAMS: &str = r#"
[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.0, min = -1.0, max = 1.0, unit = "plain" } }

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
kind = { enum = { default = "as_shot", options = [{ key = "as_shot", label = "As Shot" }, { key = "custom", label = "Custom…" }] } }

[[params]]
key = "tone"
label = "Tone"
kind = { color = { default = [0.1, 0.2, 0.3] } }

[[params]]
key = "center"
label = "Center"
kind = { point = { default = { x = 0.5, y = 0.25 }, unit = "long_edge_fraction" } }

[[params]]
key = "box"
label = "Box"
kind = { rect = { default = { min = { x = 0.0, y = 0.0 }, max = { x = 1.0, y = 0.5 } }, unit = "long_edge_fraction" } }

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
key = "zones"
label = "Zones"
kind = { hue_zones = { default = { shape = "split", angle = 30.0 } } }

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
  { key = "hue", label = "Hue", kind = { float = { default = 0.0, min = 0.0, max = 360.0, unit = "plain" } } },
  { key = "on", label = "On", kind = { bool = { default = true } } },
] } }

[[params]]
key = "stops"
label = "Stops"
kind = { list = { item = { float = { default = 0.5, min = 0.0, max = 1.0, unit = "plain" } }, default_len = 2 } }
"#;

fn tool(id: &str, luau: &str) -> Result<ToolDef, String> {
    let mut def = unattached(id, luau)?;
    attach(&mut def, &Host::without_capabilities())?;
    Ok(def)
}

fn needing(mut def: ToolDef, needs: &[HostCapability]) -> ToolDef {
    def.luau.as_mut().expect("a Luau tool").needs = needs.to_vec();
    def
}

fn unattached(id: &str, luau: &str) -> Result<ToolDef, String> {
    unattached_with(id, luau, PARAMS)
}

fn unattached_with(id: &str, luau: &str, params: &str) -> Result<ToolDef, String> {
    let toml = prism_core::package::in_this_package_format(&format!(
        "id = \"{id}\"\nversion = 2\nname = \"Test\"\nicon = \"i.svg\"\n\n\
         [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n{params}"
    ));
    let luau = luau.to_string();
    let def = ToolDef::from_files(&|n| match n {
        "tool.toml" => Some(toml.clone().into_bytes()),
        "i.svg" => Some(b"<svg/>".to_vec()),
        "s.wgsl" => {
            Some(b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".to_vec())
        }
        "tool.luau" => Some(luau.clone().into_bytes()),
        _ => None,
    })
    .map_err(|e| e.to_string())?;
    Ok(def)
}

fn ctx() -> Ctx {
    Ctx::new(0.5, Size::new(4000, 3000), Rect::from_size(1.0, 0.75))
}

#[track_caller]
fn render_px(outcome: HookOutcome<prism_core::tool::Length>) -> f32 {
    match value(outcome) {
        prism_core::tool::Length::RenderPx(px) => px,
        other => panic!("expected render px, got {other:?}"),
    }
}

fn value<T: std::fmt::Debug>(outcome: HookOutcome<T>) -> T {
    match outcome {
        HookOutcome::Value(v) => v,
        other => panic!("expected a value, got {other:?}"),
    }
}

#[track_caller]
fn failure<T: std::fmt::Debug>(outcome: HookOutcome<T>) -> String {
    match outcome {
        HookOutcome::Failed(f) => f.reason,
        other => panic!("expected a failure, got {other:?}"),
    }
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
        function hooks.reach(p, ctx, pass)
          for _, name in absent do assert(_G[name] == nil, name .. " is reachable") end
          for _, name in present do assert(_G[name] ~= nil, name .. " is missing") end
          assert(prism.api == nil and prism.f32 == nil)
          assert(not pcall(function() math.floor = nil end), "libraries are read-only")
          assert(not pcall(function() prism.solve3 = nil end), "prism is read-only")
          assert(not pcall(function() ctx.render_px_per_source_px = 2 end), "ctx is read-only")
          assert(not pcall(function() ctx.frame_pt.max = vector.one end), "ctx is read-only throughout")
          assert(pass == "p")
          return { render_px = 7 }
        end
        return hooks
        "#,
    )
    .unwrap();
    assert_eq!(
        render_px(
            def.callbacks
                .reach(Caller::Plan, &def.default_params(), &ctx(), "p")
        ),
        7.0
    );
}

#[test]
fn runs_answers_for_a_pass_from_the_params_and_the_scale() {
    let def = tool(
        "t.runs",
        r#"
        return { runs = function(p, ctx, pass)
          return pass == "small" and p.on and ctx.render_px_per_source_px < 1
        end }
        "#,
    )
    .unwrap();
    let off = def.default_params();
    let on = off.clone().with("on", true);
    let full_size = Ctx::new(1.0, Size::new(4000, 3000), Rect::from_size(1.0, 0.75));
    let runs =
        |p: &Params, ctx: &Ctx, pass: &str| value(def.callbacks.runs(Caller::Plan, p, ctx, pass));
    assert!(runs(&on, &ctx(), "small"));
    assert!(!runs(&on, &ctx(), "large"));
    assert!(!runs(&on, &full_size, "small"));
    assert!(!runs(&off, &ctx(), "small"));
}

#[test]
fn runs_that_answers_with_anything_but_a_boolean_fails() {
    for (answer, named) in [("nil", "nil"), ("1", "number"), ("'yes'", "string")] {
        let def = tool(
            "t.runs-wrong",
            &format!("return {{ runs = function(p, ctx, pass) return {answer} end }}"),
        )
        .unwrap();
        let reason = failure(
            def.callbacks
                .runs(Caller::Plan, &def.default_params(), &ctx(), "p"),
        );
        assert!(
            reason.contains(&format!("runs: expected a boolean, got {named}")),
            "{reason}"
        );
    }
}

#[test]
fn f32_rounds_every_kind_of_double_as_a_cast_does() {
    let (one, step) = (1.0f64, f32::EPSILON as f64);
    let largest = f32::MAX as f64;
    let half_a_step_past_the_largest = largest + (largest - f32::MAX.next_down() as f64) / 2.0;
    let smallest_subnormal = f32::from_bits(1) as f64;
    let mut doubles = vec![
        0.0,
        0.1,
        0.5,
        1.0 / 3.0,
        one + step / 2.0,
        one + 3.0 * step / 2.0,
        (one + step / 2.0).next_up(),
        (one + step / 2.0).next_down(),
        largest,
        half_a_step_past_the_largest,
        half_a_step_past_the_largest.next_down(),
        f64::MAX,
        f64::INFINITY,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        smallest_subnormal,
        smallest_subnormal / 2.0,
        (smallest_subnormal / 2.0).next_up(),
        smallest_subnormal * 1.5,
        f32::MIN_POSITIVE as f64,
        (f32::MIN_POSITIVE as f64).next_down(),
        16_777_217.0,
        9_007_199_254_740_993.0,
    ];
    let mut bits = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..20_000 {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        doubles.push(f64::from_bits(bits));
        doubles.push((bits as f64 / u64::MAX as f64) * 2.0f64.powi((bits % 300) as i32 - 170));
    }
    let lua = Lua::new();
    let rounds: Function = lua
        .load(format!("{}return f32", host_types::declarations()))
        .eval()
        .unwrap();
    for x in doubles.iter().flat_map(|x| [*x, -x]) {
        let rounded: f64 = rounds.call(x).unwrap();
        let cast = x as f32 as f64;
        match cast.is_nan() {
            true => assert!(rounded.is_nan(), "{x:e}"),
            false => assert_eq!(rounded.to_bits(), cast.to_bits(), "{x:e}"),
        }
    }
}

#[test]
fn f32_of_no_number_is_an_error() {
    for argument in ["nil", "{}", "true", "vector.one"] {
        let script = format!("local x = f32({argument})\nreturn {{}}");
        let e = tool("t.f32", &script).expect_err("the script fails");
        assert!(e.contains("number expected"), "{argument}: {e}");
    }
}

#[test]
fn f32_stands_before_the_first_line_and_moves_no_line() {
    let e = tool(
        "t.f32_lines",
        "--!strict\nlocal half = f32(0.5)\nerror(half)",
    )
    .expect_err("the script fails");
    assert!(e.contains("tool.luau:3: 0.5"), "{e}");
}

#[test]
fn a_bad_script_fails_the_load() {
    let cases = [
        ("return 1", "must return a table"),
        ("return { reach = 1 }", "`reach` is a number"),
        ("return { roi = function() end }", "unknown hook `roi`"),
        ("return {", "tool.luau:1"),
        ("error('boom')", "boom"),
        ("while true do end", "ran past its budget"),
    ];
    for (src, want) in cases {
        let e = tool("t.bad", src)
            .err()
            .unwrap_or_else(|| panic!("{src} loaded"));
        assert!(e.contains(want), "{src}: {e}");
    }
}

#[test]
fn a_hook_that_writes_nothing_leaves_every_param() {
    let def = tool("t.round", "return { drag = function(p, ctx, id, at) end }").unwrap();
    let mut p = def.default_params();
    p.set("mode", ParamValue::Enum("custom".into()));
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
    p.set(
        "mask",
        ParamValue::Blob(Some(prism_core::params::BlobRef("m1".into()))),
    );
    let before = p.clone();
    value(def.drag(Caller::Plan, &mut p, &ctx(), "x", Pt::new(0.0, 0.0)));
    assert_eq!(p, before);
}

#[test]
fn hooks_see_and_write_plain_values() {
    let def = tool(
        "t.values",
        r#"
        return {
          drag = function(p, ctx, id, at)
            assert(not pcall(function() p.amount = 1 end), "p is read-only")
            assert(p.mode == "as_shot")
            assert(typeof(p.tone) == "vector" and p.tone.y == f32(0.2))
            assert(p.box.max == vector.create(1, 0.5) and #p.curve == 2 and p.curve[2].y == 1)
            assert(p.range.y > 0.79 and p.matrix[2][2] == 1 and p.model == "a")
            assert(#p.stops == 2 and p.band.on == true)
            assert(p.zones.shape == "split" and p.zones.angle == 30)
            assert(ctx.source_size_px == vector.create(4000, 3000) and ctx.frame_pt.max.y == 0.75)
            assert(ctx.as_shot == nil)
            return {
              center = at,
              tone = p.tone * 2,
              box = { min = vector.create(0.1, 0.2), max = at / ctx.frame_pt.max },
              mode = "custom",
              amount = prism.clamped("amount", 5),
              count = prism.clamped("count", -3),
              ["band.hue"] = 90,
              stops = { p.stops[1], p.stops[2], 0.25 },
              ramp = prism.default,
              zones = { shape = "right_angle", angle = 75 },
              curve = { p.curve[1], vector.create(0.5, 0.6), p.curve[2] },
            }
          end,
        }
        "#,
    )
    .unwrap();
    let mut p = def.default_params();
    p.set("ramp", ParamValue::Gradient(Default::default()));
    value(def.drag(Caller::Plan, &mut p, &ctx(), "c", Pt::new(0.3, 0.4)));
    assert_eq!(
        p.at_as::<Pt>(param_path!("center")),
        Some(Pt::new(0.3, 0.4))
    );
    assert_eq!(
        p.at_as::<[f32; 3]>(param_path!("tone")),
        Some([0.2, 0.4, 0.6])
    );
    let b = Rect::new(Pt::new(0.1, 0.2), Pt::new(0.3, 0.4 / 0.75));
    assert_eq!(p.at_as::<Rect>(param_path!("box")), Some(b));
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into())
    );
    assert_eq!(p.at_as::<f32>(param_path!("amount")), Some(1.0));
    assert_eq!(p.at_as::<i32>(param_path!("count")), Some(0));
    assert_eq!(p.at_as::<f32>(param_path!("band.hue")), Some(90.0));
    assert_eq!(p.at_as::<f32>(param_path!("stops.2")), Some(0.25));
    assert_eq!(
        p.at_as::<HueZones>(param_path!("zones")),
        Some(HueZones {
            shape: HueZonesShape::RightAngle,
            angle: 75.0
        })
    );
    assert_eq!(
        p.at_as::<prism_core::params::Curve>(param_path!("curve"))
            .unwrap()
            .points
            .len(),
        3
    );
    assert_eq!(
        p.at(param_path!("ramp")),
        def.default_params().at(param_path!("ramp"))
    );
}

fn stroke(bad: &str) -> String {
    format!(
        "{{ strokes = {{ {{ points = {{ {{ at = vector.one, pressure = 1 }}, {bad} }}, \
         radius = 1, hardness = 1, flow = 1, erase = false }} }} }}"
    )
}

#[test]
fn a_bad_write_leaves_the_params_and_reports() {
    let cases = [
        ("5", "expected a table of writes or nil, got number"),
        ("{ [1] = 2 }", "keyed by a param path, not a number"),
        ("{ nope = 1 }", "no parameter at `nope`"),
        ("{ ['box.mid'] = 1 }", "no parameter at `box.mid`"),
        ("{ ['a..b'] = 1 }", "empty segment"),
        ("{ amount = 'x' }", "amount: expected a number"),
        ("{ amount = 5 }", "`amount`: 5 is outside -1..=1"),
        ("{ count = -3 }", "`count`: -3 is outside 0..=10"),
        ("{ count = 1.5 }", "count: expected an integer"),
        ("{ mode = 'other' }", "not one of as_shot, custom"),
        (
            "{ zones = { shape = 'round', angle = 0 } }",
            "zones.shape: `round` is not a shape of hue zones",
        ),
        (
            "{ center = { x = 1, y = 1 } }",
            "center: expected a vector, got table",
        ),
        (
            "{ tone = vector.create(1, 0/0, 1) }",
            "tone.y: expected a finite number",
        ),
        (
            "{ box = { min = vector.zero, max = vector.one, mid = 1 } }",
            "box: unknown field `mid`",
        ),
        (
            "{ box = { min = 1 } }",
            "box.min: expected a vector, got number",
        ),
        ("{ band = { hue = 1 } }", "band.on: missing"),
        (
            "{ band = prism.default, ['band.hue'] = 2 }",
            "one holds the other",
        ),
        ("{ ['stops.2'] = 1 }", "no parameter at `stops.2`"),
        ("{ mask = 'other' }", "read-only"),
        ("{ stops = { [2] = 1 } }", "no holes"),
        ("{ amount = 0/0 }", "finite"),
        (
            &stroke("{ at = vector.zero }"),
            "strokes.0.points.1.pressure: expected a number",
        ),
        (
            &stroke("{ at = vector.zero, pressure = 1, z = 1 }"),
            "strokes.0.points.1: unknown field `z`",
        ),
        (
            &stroke("{ at = vector.zero, pressure = 1e39 }"),
            "strokes.0.points.1.pressure: 1000000000000000000000000000000000000000 is too large",
        ),
        (
            &stroke("{ at = vector.create(0, 0/0), pressure = 1 }"),
            "strokes.0.points.1.at.y: expected a finite",
        ),
        (
            &stroke("setmetatable({ at = vector.zero }, { __index = { pressure = 1 } })"),
            "pressure: expected a number",
        ),
        (
            "{ strokes = { { points = { [2] = 1 }, radius = 1, hardness = 1, flow = 1, erase = false } } }",
            "no holes",
        ),
    ];
    for (i, (writes, want)) in cases.iter().enumerate() {
        let id = format!("t.write{i}");
        let def = tool(
            &id,
            &format!("return {{ drag = function(p) return {writes} end }}"),
        )
        .unwrap();
        let mut p = def.default_params();
        let before = p.clone();
        let reason = failure(def.drag(Caller::Plan, &mut p, &ctx(), "x", Pt::new(0.0, 0.0)));
        assert_eq!(p, before, "{writes}");
        assert!(reason.contains(want), "{writes}: {reason}");
    }
}

#[test]
fn prism_clamped_keeps_a_number_in_its_params_range() {
    let def = tool(
        "t.clamped",
        r#"return { drag = function(p, ctx, id)
          if id == "bad" then return { amount = prism.clamped("mode", 1) } end
          return { amount = prism.clamped("amount", -2), ["band.hue"] = prism.clamped("band.hue", 900) }
        end }"#,
    )
    .unwrap();
    let mut p = def.default_params();
    value(def.drag(Caller::Plan, &mut p, &ctx(), "x", Pt::new(0.0, 0.0)));
    assert_eq!(p.at_as::<f32>(param_path!("amount")), Some(-1.0));
    assert_eq!(p.at_as::<f32>(param_path!("band.hue")), Some(360.0));
    let e = failure(def.drag(Caller::Plan, &mut p, &ctx(), "bad", Pt::new(0.0, 0.0)));
    assert!(e.contains("`mode` is not a number param"), "{e}");
}

#[test]
fn read_only_hooks_get_a_frozen_up_to_date_table() {
    let def = tool(
        "t.cache",
        r#"
        local seen = nil
        return {
          reach = function(p)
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
            assert(seen == nil or seen == p)
            seen = p
            return { render_px = math.round(p.amount * 100) + 1000 * p.count + (if p.model == nil then 5000 else 0) }
          end,
          drag = function(p) return { amount = 0.25, ["band.hue"] = 3 } end,
        }
        "#,
    )
    .unwrap();
    let reach = |p: &Params| render_px(def.callbacks.reach(Caller::Plan, p, &ctx(), "p"));
    let a = def.default_params().with("amount", 0.5f32);
    let mut b = a.clone().with("count", 3).with("amount", -0.1f32);
    b.remove(&prism_core::ParamPath::key("model"));
    for _ in 0..2 {
        assert_eq!(reach(&a), 1050.0);
        assert_eq!(reach(&b), 7990.0);
    }
    let mut c = a.clone();
    value(def.drag(Caller::Plan, &mut c, &ctx(), "x", Pt::new(0.0, 0.0)));
    assert_eq!(c.at_as::<f32>(param_path!("amount")), Some(0.25));
    assert_eq!(
        reach(&a),
        1050.0,
        "a drag's writes change its params, not the cached table"
    );
    assert_eq!(reach(&c), 1025.0);
}

#[test]
fn ctx_is_cached_until_it_changes() {
    let def = tool(
        "t.ctx_cache",
        r#"
        local last = nil
        return { reach = function(p, ctx)
          local same = ctx == last
          last = ctx
          return { render_px = (if same then 1000 else 0) + math.round(ctx.render_px_per_source_px * 100) }
        end }
        "#,
    )
    .unwrap();
    let p = def.default_params();
    let a = ctx();
    let lens = std::sync::Arc::new(prism_core::io::LensInfo::default());
    let mut with_lens = a.clone();
    with_lens.lens = Some(lens.clone());
    let mut other_lens = a.clone();
    other_lens.lens = Some(std::sync::Arc::new(prism_core::io::LensInfo::default()));
    let mut with_data = a.clone();
    with_data.host = a.host.with_ml(Some(Arc::new(FakeMl::instant())));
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
        assert_eq!(
            render_px(def.callbacks.reach(Caller::Plan, &p, c, "p")),
            want as f32,
            "call {i}"
        );
    }
}

#[test]
fn geometry_handles_and_strokes_convert() {
    let def = tool(
        "t.geo",
        r#"
        return {
          inverse = function(p, ctx) return function(pt) return vector.create(pt.x * 2, pt.y + ctx.render_px_per_source_px) end end,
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
    assert_eq!(
        value(cb.inverse(Caller::Plan, &p, &ctx(), Pt::new(0.25, 0.1))),
        Pt::new(0.5, 0.6)
    );
    let r = Rect::from_size(1.0, 0.5);
    assert_eq!(
        value(cb.bounds(Caller::Plan, &p, &ctx(), r)),
        Rect::from_size(0.5, 0.5)
    );
    let h = value(cb.handles(Caller::Plan, &p, &ctx()));
    let shapes: Vec<_> = h.iter().map(|h| h.shape.clone()).collect();
    assert_eq!(
        shapes,
        [
            HandleShape::Point,
            HandleShape::Line(Pt::new(1.0, 1.0)),
            HandleShape::Ellipse {
                rx: 0.1,
                ry: 0.2,
                angle: 30.0
            },
            HandleShape::Rect(Rect::from_size(1.0, 0.5)),
        ]
    );
    assert_eq!(h[0].at, Pt::new(0.5, 0.25));
    let mut q = p.clone();
    let ev = |phase, x: f32| StrokeEvent {
        phase,
        at: Pt::new(x, 0.1),
        pressure: 0.5,
    };
    value(cb.stroke(Caller::Plan, &mut q, &ctx(), ev(Phase::Move, 0.1)));
    assert_eq!(q, p, "a move before any stroke adds nothing");
    for (phase, x) in [
        (Phase::Begin, 0.7),
        (Phase::Move, 0.2),
        (Phase::End, 0.3),
        (Phase::Begin, 0.4),
    ] {
        value(cb.stroke(Caller::Plan, &mut q, &ctx(), ev(phase, x)));
    }
    let strokes = q
        .at_as::<Vec<prism_core::shared::Shared<prism_core::params::Stroke>>>(param_path!(
            "strokes"
        ))
        .unwrap();
    let amount = p.at_as::<f32>(param_path!("amount")).unwrap();
    let point = |x: f32, y: f32, pressure: f32| prism_core::params::StrokePoint {
        at: Pt::new(x, y),
        pressure,
    };
    assert_eq!(strokes.len(), 2);
    assert_eq!(
        strokes[0].points,
        [point(0.7, 0.1, 0.5), point(0.4, 0.2, 1.0)]
    );
    assert_eq!((strokes[0].radius, strokes[1].points.len()), (amount, 1));
    assert_eq!(q.len(), p.len(), "nothing else changes");
    assert!(value(cb.identity(Caller::Plan, &p)));
    assert_eq!(value(cb.bake_size(&p, &ctx())).value, 512);
    assert!(!cb.defines(Hook::Forward) && !cb.defines(Hook::Drag));
}

#[test]
fn a_point_map_is_built_once_for_the_params_and_ctx_it_was_built_from() {
    let def = tool(
        "t.point_map",
        r#"
        local builds = 0
        return {
          inverse = function(p, ctx)
            builds += 1
            local shift = p.amount
            return function(pt) return pt + vector.create(shift, 0) end
          end,
          reach = function(p, ctx) return { render_px = builds } end,
        }
        "#,
    )
    .unwrap();
    let (cb, p) = (&def.callbacks, def.default_params());
    let builds = || render_px(cb.reach(Caller::Plan, &p, &ctx(), "p"));
    let samples = [Pt::new(0.0, 0.0), Pt::new(0.5, 0.25), Pt::new(1.0, 0.75)];
    let shifted = value(cb.inverse_each(Caller::Plan, &p, &ctx(), &samples));
    assert_eq!(
        shifted.len(),
        samples.len(),
        "one point out for every point in"
    );
    assert_eq!(builds(), 1.0, "a batch builds the map once");
    let _ = value(cb.inverse(Caller::Plan, &p, &ctx(), Pt::new(0.1, 0.1)));
    assert_eq!(builds(), 1.0, "the same params and ctx reuse the built map");
    let moved = p.clone().with("amount", 0.9f32);
    assert_eq!(
        value(cb.inverse(Caller::Plan, &moved, &ctx(), Pt::new(0.0, 0.0))),
        Pt::new(0.9, 0.0)
    );
    assert_eq!(builds(), 2.0, "new params build a new map");
    let scaled = Ctx::new(0.25, ctx().source_size, ctx().frame);
    let _ = value(cb.inverse(Caller::Plan, &moved, &scaled, Pt::new(0.0, 0.0)));
    assert_eq!(builds(), 3.0, "a new ctx builds a new map");
}

#[test]
fn a_planned_point_map_keeps_mapping_for_its_own_params_after_other_calls_change_the_vms_inputs() {
    let def = tool(
        "t.planned_map",
        r#"
        local builds = 0
        return {
          inverse = function(p, ctx)
            builds += 1
            local shift = p.amount
            return function(pt) return pt + vector.create(shift, 0) end
          end,
          reach = function(p, ctx) return { render_px = builds } end,
        }
        "#,
    )
    .unwrap();
    let (cb, p) = (&def.callbacks, def.default_params().with("amount", 0.5f32));
    let builds = || render_px(cb.reach(Caller::Plan, &p, &ctx(), "p"));
    let HookOutcome::Value(planned) = cb.inverse_map(Caller::Plan, &p, &ctx()) else {
        panic!("the map is planned")
    };
    let moved = p.clone().with("amount", -0.5f32);
    assert_eq!(
        value(cb.inverse(Caller::Gesture, &moved, &ctx(), Pt::new(0.0, 0.0))),
        Pt::new(-0.5, 0.0)
    );
    let before_the_tile = builds();
    assert_eq!(
        planned(Caller::Plan, &[Pt::new(0.0, 0.0)]).unwrap(),
        vec![Pt::new(0.5, 0.0)],
        "the planned map still maps for the params it was planned with"
    );
    assert_eq!(
        builds(),
        before_the_tile,
        "and it never rebuilds the map, whatever the VM saw since"
    );
}

#[test]
fn a_planned_point_map_that_reads_its_params_when_called_reads_its_own_params_after_another_call_changed_the_vms()
 {
    let def = tool(
        "t.late_reading_map",
        r#"
        return {
          inverse = function(p, ctx)
            return function(pt) return pt + vector.create(p.amount, 0) end
          end,
        }
        "#,
    )
    .unwrap();
    let (cb, p) = (&def.callbacks, def.default_params().with("amount", 0.5f32));
    let HookOutcome::Value(planned) = cb.inverse_map(Caller::Plan, &p, &ctx()) else {
        panic!("the map is planned")
    };
    let moved = p.clone().with("amount", -0.5f32);
    assert_eq!(
        value(cb.inverse(Caller::Gesture, &moved, &ctx(), Pt::new(0.0, 0.0))),
        Pt::new(-0.5, 0.0)
    );
    assert_eq!(
        planned(Caller::Plan, &[Pt::new(0.0, 0.0)]).unwrap(),
        vec![Pt::new(0.5, 0.0)],
        "the planned map reads the params it was planned with"
    );
}

#[test]
fn a_map_hook_that_returns_a_point_instead_of_a_point_map_fails() {
    let def = tool(
        "t.old_map",
        "return { inverse = function(p, ctx) return vector.zero end }",
    )
    .unwrap();
    let reason = failure(def.callbacks.inverse(
        Caller::Plan,
        &def.default_params(),
        &ctx(),
        Pt::new(0.0, 0.0),
    ));
    assert!(
        reason.contains("expected the function that maps one point"),
        "{reason}"
    );
}

#[test]
fn handles_and_status_run_once_for_the_same_inputs_even_when_they_fail() {
    let def = tool(
        "t.ui_hooks",
        r#"
        local handle_runs, status_runs = 0, 0
        return {
          handles = function(p, ctx)
            handle_runs += 1
            if p.amount > 0.8 then error("too much") end
            return {}
          end,
          status = function(p, ctx, probe)
            status_runs += 1
            return if probe then "probed" else nil
          end,
          reach = function(p, ctx) return { render_px = handle_runs * 100 + status_runs } end,
        }
        "#,
    )
    .unwrap();
    let cb = &def.callbacks;
    let p = def.default_params();
    let runs = |p: &Params| render_px(cb.reach(Caller::Plan, p, &ctx(), "p"));
    let _ = value(cb.handles(Caller::Plan, &p, &ctx()));
    let _ = value(cb.handles(Caller::Plan, &p, &ctx()));
    assert_eq!(runs(&p), 100.0, "the second call reuses the outcome");
    let failing = p.clone().with("amount", 0.9f32);
    failure(cb.handles(Caller::Plan, &failing, &ctx()));
    failure(cb.handles(Caller::Plan, &failing, &ctx()));
    assert_eq!(
        runs(&failing),
        200.0,
        "a failure its inputs explain is reused too"
    );
    let _ = value(cb.handles(Caller::Plan, &p, &ctx()));
    assert_eq!(
        runs(&p),
        300.0,
        "inputs that change back run the hook again"
    );

    let probe = prism_core::tool::ProbeValue::default();
    assert_eq!(value(cb.status(Caller::Plan, &p, &ctx(), None)), None);
    assert_eq!(value(cb.status(Caller::Plan, &p, &ctx(), None)), None);
    assert_eq!(
        value(cb.status(Caller::Plan, &p, &ctx(), Some(&probe))).as_deref(),
        Some("probed")
    );
    assert_eq!(
        value(cb.status(Caller::Plan, &p, &ctx(), Some(&probe))).as_deref(),
        Some("probed")
    );
    assert_eq!(runs(&p), 302.0, "status reruns only when its probe changes");
}

#[test]
fn the_crop_views_hooks_run_once_for_the_same_inputs_even_when_they_fail() {
    let def = tool(
        "t.crop_view_hooks",
        r#"
        local cropping_runs, uncropped_runs = 0, 0
        return {
          cropping = function(p, ctx)
            cropping_runs += 1
            if p.amount > 0.8 then error("too much") end
            return nil
          end,
          uncropped = function(p)
            uncropped_runs += 1
            return {}
          end,
          reach = function(p, ctx) return { render_px = cropping_runs * 100 + uncropped_runs } end,
        }
        "#,
    )
    .unwrap();
    let p = def.default_params();
    let runs = |p: &Params| render_px(def.callbacks.reach(Caller::Plan, p, &ctx(), "p"));
    for _ in 0..3 {
        let _ = value(def.cropping(Caller::Gesture, &p, &ctx()));
        let _ = value(def.uncropped(Caller::Gesture, &p));
    }
    assert_eq!(
        runs(&p),
        101.0,
        "repeated calls in one frame reuse the outcome"
    );
    let failing = p.clone().with("amount", 0.9f32);
    failure(def.cropping(Caller::Gesture, &failing, &ctx()));
    failure(def.cropping(Caller::Gesture, &failing, &ctx()));
    assert_eq!(
        runs(&failing),
        201.0,
        "a failure its inputs explain is reused too"
    );
    let _ = value(def.uncropped(Caller::Gesture, &p));
    assert_eq!(
        runs(&p),
        202.0,
        "inputs that change back run the hook again"
    );
}

#[test]
fn a_bad_stroke_result_adds_nothing() {
    let cases = [
        ("1", "expected a stroke, a point or nil, got number"),
        ("{ at = vector.one }", "stroke.pressure: expected a number"),
        (
            "{ at = vector.one, pressure = 1, z = 1 }",
            "unknown field `z`",
        ),
        (
            "{ points = {}, radius = 1 }",
            "stroke.hardness: expected a number",
        ),
    ];
    for (i, (ret, want)) in cases.iter().enumerate() {
        let id = format!("t.stroke{i}");
        let def = tool(
            &id,
            &format!("return {{ stroke = function(p, ctx, ev) return {ret} end }}"),
        )
        .unwrap();
        let mut p = def.default_params();
        let before = p.clone();
        let ev = StrokeEvent {
            phase: Phase::Begin,
            at: Pt::new(0.0, 0.0),
            pressure: 1.0,
        };
        let reason = failure(def.callbacks.stroke(Caller::Plan, &mut p, &ctx(), ev));
        assert_eq!(p, before, "{ret}");
        assert!(reason.contains(want), "{ret}: {reason}");
    }
    let luau = "return { stroke = function() return nil end }";
    let none = PARAMS.replace("kind = \"strokes\"", "kind = { text = { default = \"\" } }");
    let two =
        format!("{PARAMS}\n[[params]]\nkey = \"more\"\nlabel = \"More\"\nkind = \"strokes\"\n");
    for params in [none, two] {
        let e = attach(
            &mut unattached_with("t.strokes", luau, &params).unwrap(),
            &Host::without_capabilities(),
        )
        .unwrap_err();
        assert!(
            e.contains("`stroke` needs exactly one `strokes` param"),
            "{e}"
        );
    }
}

#[test]
fn lens_warp_names_the_parts() {
    use prism_core::tool::LensWarpParts;
    let def = tool(
        "t.warp",
        "return { lens_warp = function(p) if p.amount > 0.9 then return 1 end return { distortion = p.on } end }",
    )
    .unwrap();
    let f = |p: &Params| def.callbacks.lens_warp(Caller::Plan, p);
    let p = def.default_params();
    let parts = |distortion| LensWarpParts {
        distortion,
        chromatic_aberration: false,
    };
    assert_eq!(value(f(&p.clone().with("on", true))), parts(true));
    assert_eq!(value(f(&p.clone().with("on", false))), parts(false));
    assert!(failure(f(&p.with("amount", 1.0f32))).contains("lens_warp: expected a table"));
}

#[test]
fn on_change_gets_the_path() {
    let def = tool(
        "t.change",
        "return { on_change = function(p, ctx, path) if path == 'band.hue' then return { amount = p.band.hue / 360 } end return nil end }",
    )
    .unwrap();
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        param_path!("band.hue"),
        ParamValue::Float(180.0),
    )
    .unwrap();
    assert_eq!(p.at_as::<f32>(param_path!("amount")), Some(0.5));
}

#[test]
fn on_change_may_write_the_path_that_changed_and_its_write_wins() {
    let def = tool(
        "t.change_own",
        "return { on_change = function(p) return { amount = prism.clamped('amount', p.amount * 2), count = 4 } end }",
    )
    .unwrap();
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        param_path!("amount"),
        ParamValue::Float(0.375),
    )
    .unwrap();
    assert_eq!(p.at_as::<f32>(param_path!("amount")), Some(0.75));
    assert_eq!(p.at_as::<i32>(param_path!("count")), Some(4));
}

#[test]
fn an_on_change_write_that_fails_its_check_refuses_the_choice() {
    let def = tool(
        "t.change_range",
        "return { on_change = function(p) return { amount = 3 } end }",
    )
    .unwrap();
    let mut p = def.default_params();
    let before = p.clone();
    let err = def
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            param_path!("band.hue"),
            ParamValue::Float(90.0),
        )
        .unwrap_err();
    assert!(
        matches!(err, prism_core::params::ParamError::OnChangeWrote { .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("`amount`: 3 is outside -1..=1"),
        "{err}"
    );
    assert_eq!(
        p, before,
        "neither the user's choice nor the hook's writes land"
    );
}

#[test]
fn an_on_change_write_of_the_wrong_kind_fails_the_hook() {
    let def = tool(
        "t.change_bad",
        "return { on_change = function(p) return { amount = 'loud' } end }",
    )
    .unwrap();
    let mut p = def.default_params();
    let before = p.clone();
    let err = def
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            param_path!("band.hue"),
            ParamValue::Float(90.0),
        )
        .unwrap_err();
    assert!(
        matches!(err, prism_core::params::ParamError::HookFailed { .. }),
        "{err}"
    );
    assert_eq!(p, before, "neither the user's write nor the proposal lands");
}

#[test]
fn on_change_has_a_larger_budget_than_drag() {
    let steps = (HOOK_STEPS.0 + ON_CHANGE_STEPS.0) / 2;
    let spin = format!("function(p) for i = 1, {steps} do end return {{}} end");
    let def = tool(
        "t.change_slow",
        &format!("return {{ on_change = {spin}, drag = {spin} }}"),
    )
    .unwrap();
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        param_path!("amount"),
        ParamValue::Float(1.0),
    )
    .unwrap();
    let reason = failure(def.drag(Caller::Plan, &mut p, &ctx(), "x", Pt::new(0.0, 0.0)));
    assert!(
        reason.contains(&format!("budget of {} steps", HOOK_STEPS.0)),
        "{reason}"
    );
}

#[test]
fn the_budget_stops_a_hook_at_the_same_step_however_busy_the_machine_is() {
    let loop_of =
        |n: u64| format!("return {{ handles = function() for i = 1, {n} do end return {{}} end }}");
    let under = tool("t.under", &loop_of(HOOK_STEPS.0 - 64)).unwrap();
    let p = under.default_params();
    let busy = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let load: Vec<_> = (0..std::thread::available_parallelism().map_or(4, |n| n.get()))
        .map(|_| {
            let busy = busy.clone();
            std::thread::spawn(move || {
                let mut x = 0u64;
                while busy.load(std::sync::atomic::Ordering::Relaxed) {
                    x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
                }
            })
        })
        .collect();
    for _ in 0..20 {
        value(under.callbacks.handles(Caller::Plan, &p, &ctx()));
        let over = tool("t.over", &loop_of(HOOK_STEPS.0 + 64)).unwrap();
        let HookOutcome::Failed(f) = over.callbacks.handles(Caller::Plan, &p, &ctx()) else {
            panic!("past the budget fails")
        };
        assert_eq!(f.fault, prism_core::tool::HookFault::OverBudget, "{f:?}");
    }
    busy.store(false, std::sync::atomic::Ordering::Relaxed);
    load.into_iter().for_each(|t| t.join().unwrap());
}

#[test]
fn migrate_runs_each_step_from_the_saved_version_on_the_tree_the_last_left() {
    let def = tool(
        "t.migrate",
        r#"
        return {
          migrate = {
            [1] = function(p)
              assert(not pcall(function() p.erase = 1 end), "a step reads a frozen copy")
              if p.broken then error("can't read v1") end
              return { old_mode = if p.erase then "custom" else "as_shot", ["band.hue"] = 7 }
            end,
            [2] = function(p)
              return { mode = p.old_mode, ["band.on"] = p.band.hue == 7, amount = p.amount * 2 }
            end,
          },
        }
        "#,
    )
    .unwrap();
    let band = def
        .default_params()
        .at(param_path!("band"))
        .unwrap()
        .clone();
    let old = Params::default()
        .with("erase", true)
        .with("amount", 0.25f32)
        .with("band", band);
    let new = value(def.callbacks.migrate(1, old));
    assert_eq!(
        new.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into())
    );
    assert_eq!(new.at_as::<bool>(param_path!("band.on")), Some(true));
    assert_eq!(new.at_as::<f32>(param_path!("amount")), Some(0.5));
    assert_eq!(
        new.at(&prism_core::ParamPath::key("old_mode")),
        None,
        "keys the schema lacks are dropped"
    );
    assert_eq!(new.at(&prism_core::ParamPath::key("erase")), None);
    assert_eq!(
        new.at_as::<i32>(param_path!("count")),
        Some(1),
        "missing keys take their defaults"
    );
    let from_2 = value(
        def.callbacks
            .migrate(2, def.default_params().with("amount", 0.125f32)),
    );
    assert_eq!(
        from_2.at_as::<f32>(param_path!("amount")),
        Some(0.25),
        "only the steps from the saved version run"
    );
    let err = failure(
        def.callbacks
            .migrate(1, Params::default().with("broken", true)),
    );
    assert!(err.contains("can't read v1"), "{err}");
    let err = failure(
        def.callbacks
            .migrate(2, def.default_params().with("amount", 0.75f32)),
    );
    assert!(
        err.contains("`amount`: 1.5 is outside -1..=1"),
        "a migrated value is checked, never clamped: {err}"
    );
}

#[test]
fn migrate_is_a_table_of_steps() {
    for src in [
        "return { migrate = function(from, p) return p end }",
        "return { migrate = { [0] = function(p) end } }",
        "return { migrate = { [1] = 5 } }",
    ] {
        let e = tool("t.migrate_bad", src).err().unwrap();
        assert!(e.contains("a table of steps"), "{src}: {e}");
    }
}

#[test]
fn a_runaway_hook_is_stopped_and_fails() {
    let def = tool(
        "t.slow",
        r#"
        return {
          reach = function() while true do end end,
          handles = function() return { string.rep("x", 32 * 1024 * 1024) } end,
        }
        "#,
    )
    .unwrap();
    let p = def.default_params();
    let HookOutcome::Failed(slow) = def.callbacks.reach(Caller::Plan, &p, &ctx(), "p") else {
        panic!("the runaway reach fails")
    };
    assert!(
        slow.reason
            .contains(&format!("ran past its budget of {} steps", HOOK_STEPS.0)),
        "{slow}"
    );
    assert_eq!(
        slow.fault,
        prism_core::tool::HookFault::OverBudget,
        "a spent budget is told apart from an error: {slow:?}"
    );
    let HookOutcome::Failed(big) = def.callbacks.handles(Caller::Plan, &p, &ctx()) else {
        panic!("the greedy handles fail")
    };
    assert!(
        big.reason.contains("used more than 16 MB of memory")
            && big.fault == prism_core::tool::HookFault::OutOfMemory,
        "{big:?}"
    );
}

#[test]
fn a_gesture_hook_whose_steps_are_slow_is_stopped_by_its_time_limit() {
    let def = tool(
        "t.slow_steps",
        "return { handles = function()\n\
           while true do local s = string.rep('x', 1000000); s = string.upper(s) end\n\
         end }",
    )
    .unwrap();
    let started = std::time::Instant::now();
    let HookOutcome::Failed(stopped) =
        def.callbacks
            .handles(Caller::Gesture, &def.default_params(), &ctx())
    else {
        panic!("the slow handles fail")
    };
    assert_eq!(
        stopped.fault,
        prism_core::tool::HookFault::TimedOut,
        "{stopped:?}"
    );
    assert!(
        started.elapsed() < 3 * A_GESTURE_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER,
        "stopped after {:?}",
        started.elapsed()
    );
}

#[test]
fn a_gesture_hook_that_reaches_its_time_limit_is_not_called_again_until_the_gesture_ends() {
    let def = tool(
        "t.stalls",
        "local calls = 0\n\
         return {\n\
           handles = function() return {} end,\n\
           drag = function(p, ctx, id, at)\n\
             calls += 1\n\
             if at.x > 0 then while true do local s = string.rep('x', 1000000); s = string.upper(s) end end\n\
             error('call ' .. calls)\n\
           end,\n\
         }",
    )
    .unwrap();
    let mut p = def.default_params();
    let mut drag_to = |caller: Caller, x: f32| {
        let started = std::time::Instant::now();
        let HookOutcome::Failed(failed) = def.drag(caller, &mut p, &ctx(), "h", Pt::new(x, 0.0))
        else {
            panic!("the drag fails")
        };
        (failed, started.elapsed())
    };
    assert!(drag_to(Caller::Gesture, -1.0).0.reason.contains("call 1"));
    assert!(
        drag_to(Caller::Gesture, -1.0).0.reason.contains("call 2"),
        "a script error does not stall the hook"
    );
    let (slow, took) = drag_to(Caller::Gesture, 1.0);
    assert_eq!(
        slow.fault,
        prism_core::tool::HookFault::TimedOut,
        "{slow:?}"
    );
    assert!(
        took >= A_GESTURE_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER,
        "{took:?}"
    );
    let (stalled, took) = drag_to(Caller::Gesture, -1.0);
    assert_eq!(
        stalled, slow,
        "the rest of the gesture reports the stalled outcome"
    );
    assert!(
        took < A_GESTURE_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER / 10,
        "a stalled hook is not called: {took:?}"
    );
    assert!(
        drag_to(Caller::Plan, -1.0).0.reason.contains("call 4"),
        "a plan-time call never consults the stalled set"
    );
    assert_eq!(
        value(
            def.callbacks
                .handles(Caller::Gesture, &def.default_params(), &ctx())
        ),
        vec![],
        "only the hook that stalled is stalled"
    );
    let fresh = tool(
        "t.stalls",
        "return { drag = function() error('replaced') end }",
    )
    .unwrap();
    assert!(
        failure(fresh.drag(
            Caller::Gesture,
            &mut def.default_params(),
            &ctx(),
            "h",
            Pt::new(1.0, 0.0)
        ))
        .contains("replaced"),
        "a replaced definition starts unstalled"
    );
    def.callbacks.stalled().end_gesture();
    assert!(
        drag_to(Caller::Gesture, -1.0).0.reason.contains("call 5"),
        "a new gesture calls the hook again"
    );
}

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
                 reach = function(p) return { render_px = check(p.count + 1) } end,\n\
                 handles = function(p) return grow(p.center) end,\n\
               }";
    let def = tool("t.lines", src).unwrap();
    let reason = failure(
        def.callbacks
            .reach(Caller::Plan, &def.default_params(), &ctx(), "p"),
    );
    assert!(reason.starts_with("tool.luau:3: too big"), "{reason}");
    let reason = failure(
        def.callbacks
            .handles(Caller::Plan, &def.default_params(), &ctx()),
    );
    assert!(
        reason.starts_with("tool.luau:8: attempt to perform arithmetic"),
        "{reason}"
    );
}

#[test]
fn native_loops_still_stop() {
    assert!(
        native_code(),
        "the test machine runs native code (x86-64 with AVX, or arm64)"
    );
    let spin = "local x = 0\nfor i = 1, math.huge do x = (x + i * 0.5) % 7 end\nreturn x";
    let def = tool(
        "t.native",
        &format!("return {{ reach = function() {spin} end }}"),
    )
    .unwrap();
    let reason = failure(
        def.callbacks
            .reach(Caller::Plan, &def.default_params(), &ctx(), "p"),
    );
    assert!(
        reason.contains(&format!("ran past its budget of {} steps", HOOK_STEPS.0)),
        "{reason}"
    );

    let src = format!("return {{ bake = function() {spin} end }}");
    let def = limited("t.native_bake", &src, None, Steps(100_000), BAKE_BUFFERS);
    let e = bake(&def).unwrap_err();
    assert!(e.contains("ran past its budget of 100000 steps"), "{e}");

    let e = error_of_a_bake_cancelled_before(spin);
    assert!(e.contains("cancelled"), "{e}");
}

#[test]
fn each_thread_gets_its_own_vm_up_to_the_cap() {
    let def = tool("t.threads", "local calls = 0\nreturn { reach = function() calls += 1; return { render_px = calls } end }").unwrap();
    let p = def.default_params();
    let call = || render_px(def.callbacks.reach(Caller::Plan, &p, &ctx(), "p")) as u32;
    assert_eq!(
        (call(), call(), call()),
        (1, 2, 3),
        "this thread keeps its VM"
    );
    let firsts: Vec<u32> = (0..2 * MAX_VMS)
        .map(|_| std::thread::scope(|s| s.spawn(call).join().unwrap()))
        .collect();
    assert_eq!(
        firsts.iter().filter(|n| **n == 1).count(),
        MAX_VMS - 1,
        "{firsts:?}"
    );
    assert_eq!(call(), 4, "this thread still gets its own VM back");
    std::thread::scope(|s| {
        for _ in 0..3 * MAX_VMS {
            s.spawn(|| {
                (0..50).for_each(|_| {
                    assert!(call() > 0, "threads wait for a free VM rather than fail")
                })
            });
        }
    });
}

#[test]
fn a_hook_that_fails_for_some_values_runs_for_the_others_however_often_it_failed() {
    let def = tool("t.sometimes", "return { reach = function(p) if p.amount > 0.5 then error('too far') end; return { render_px = 2 } end }").unwrap();
    let below = def.default_params();
    let mut above = def.default_params();
    above.set("amount", 0.75f32);
    for _ in 0..20 {
        assert!(
            failure(def.callbacks.reach(Caller::Plan, &above, &ctx(), "p")).ends_with("too far")
        );
    }
    assert_eq!(
        render_px(def.callbacks.reach(Caller::Plan, &below, &ctx(), "p")),
        2.0
    );
}

use prism_core::color::WorkingSpace;
use prism_core::tool::{BakeCtx, BlobData, CpuImage};

fn input() -> CpuImage {
    let size = Size::new(4, 2);
    let data = (0..2)
        .flat_map(|y| (0..4).map(move |x| [x as f32 / 4.0, y as f32 / 2.0, 0.5, 1.0]))
        .collect();
    CpuImage { size, data }
}

fn bake(def: &ToolDef) -> Result<Vec<(String, prism_core::tool::Blob)>, String> {
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: Default::default(),
    };
    pollster::block_on((def.callbacks.bake().expect("a bake"))(cx)).value
}

fn limited(id: &str, luau: &str, ml: Option<Arc<dyn Ml>>, steps: Steps, buffers: usize) -> ToolDef {
    let mut def = needing(unattached(id, luau).unwrap(), &[HostCapability::Ml]);
    let limits = Limits {
        steps_per_call: steps,
        live_image_bytes: buffers,
        ..BAKE_LIMITS
    };
    let host = Host {
        ml: Some(Arc::new(move |_| ml.clone())),
        lens_profiles: None,
    };
    attach_limited(&mut def, &host, limits).unwrap();
    def
}

struct FakeMl {
    while_running: Box<dyn Fn() + Send + Sync>,
    settings: MlSettings,
}

impl FakeMl {
    fn instant() -> Self {
        Self::that_runs(|| ())
    }

    fn that_runs(while_running: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            while_running: Box::new(while_running),
            settings: MlSettings::default(),
        }
    }
}

const FAKE_INPUT_PX: [u32; 3] = [256, 512, 1024];
const FAKE_SECOND_PASS_INPUT: u32 = 3;

fn stages_of(request: &MlRequest) -> Vec<f32> {
    let matting = match &request.matting {
        None => 0.0,
        Some(MattingStage { preferred: None }) => 0.5,
        Some(MattingStage { preferred: Some(_) }) => 1.0,
    };
    vec![
        request.quality as u32 as f32 / 2.0,
        request.second_pass as u32 as f32,
        matting,
    ]
}

impl Ml for FakeMl {
    fn models(&self, kind: MlKind) -> Vec<prism_core::host::ModelId> {
        match kind {
            MlKind::Subject => vec!["fake.subject".into()],
            MlKind::Matting => vec!["fake.matting".into()],
        }
    }

    fn settings(&self) -> &MlSettings {
        &self.settings
    }

    fn choose(&self, request: &MlRequest, input: Size) -> Result<MlChoice, String> {
        self.input_size(request, input).ok_or("not installed")?;
        let matting = match &request.matting {
            None => MattingChoice::NotAsked,
            Some(stage) => MattingChoice::Runs(
                stage
                    .preferred
                    .clone()
                    .unwrap_or_else(|| "fake.matting".into()),
            ),
        };
        Ok(MlChoice {
            model: "fake.subject".into(),
            matting,
        })
    }

    fn run(
        &self,
        _: &MlChoice,
        request: &MlRequest,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<MlMask, String> {
        (self.while_running)();
        if request.second_pass || request.matting.is_some() {
            return Ok(MlMask {
                size: Size::new(3, 1),
                values: stages_of(request),
            });
        }
        Ok(MlMask {
            size: image.size,
            values: image
                .data
                .iter()
                .map(|p| (p[0] >= 0.5) as u32 as f32)
                .collect(),
        })
    }

    fn input_size(&self, request: &MlRequest, _: Size) -> Option<u32> {
        let size = FAKE_INPUT_PX[request.quality as usize]
            * if request.second_pass {
                FAKE_SECOND_PASS_INPUT
            } else {
                1
            };
        request
            .model
            .as_ref()
            .is_none_or(|m| m.as_str() == "fake.subject")
            .then_some(size)
    }
}

#[test]
fn ml_runs_the_stages_a_request_names_and_says_its_input_size() {
    let fake: Arc<dyn Ml> = Arc::new(FakeMl::instant());
    let def = limited(
        "t.stages",
        r#"
        local hooks = {}
        function hooks.bake_size(p, ctx)
          return prism.ml.input_size({ quality = "balanced", second_pass = true }) + (prism.ml.input_size({ model = "x" }) or 1)
        end
        function hooks.bake(input, p, ctx)
          local m = assert(prism.ml.run(input, { quality = "fast", second_pass = true, matting = true, matting_model = "fake.matting" }))
          local w, h = m:size()
          assert(w == 3 and h == 1, "the mask keeps the size the last stage made")
          assert(m:get(0, 0) == 0 and m:get(1, 0) == 1 and m:get(2, 0) == 1)
          m = assert(prism.ml.run(input, { matting = true }))
          assert(m:get(0, 0) == 1 and m:get(1, 0) == 0 and m:get(2, 0) == 0.5, "matting without a model leaves the choice to the host")
          local none, why = prism.ml.run(input, { model = "x" })
          assert(none == nil and why == "not installed", why)
          local ok, e = pcall(prism.ml.input_size, { quality = "great" })
          assert(not ok and tostring(e):find("quality must be"), e)
          ok, e = pcall(prism.ml.run, input, { refine = true })
          assert(not ok and tostring(e):find("unknown option"), e)
          ok, e = pcall(prism.ml.run, input, { matting = "yes" })
          assert(not ok and tostring(e):find("matting must be a boolean"), e)
          return { mask = m }
        end
        return hooks
        "#,
        Some(fake),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    assert_eq!(
        value(def.callbacks.bake_size(&def.default_params(), &ctx())).value,
        512 * FAKE_SECOND_PASS_INPUT + 1
    );
    let blobs = bake(&def).unwrap();
    assert_eq!((blobs[0].1.width, blobs[0].1.height), (3, 1));
}

#[test]
fn the_ml_settings_a_bake_reads_and_the_models_the_host_ran_are_recorded() {
    let settings = MlSettings {
        subject_model: Some("fake.subject".into()),
        second_pass: true,
        matting: false,
        matting_model: Some("fake.matting".into()),
    };
    let fake: Arc<dyn Ml> = Arc::new(FakeMl {
        settings,
        ..FakeMl::instant()
    });
    let def = limited(
        "t.settings",
        r#"
        local hooks = {}
        local function request(): MlRequest
          local s = prism.ml.settings
          return {
            model = "fake.subject",
            second_pass = s.second_pass,
            matting = s.matting,
            matting_model = if s.matting then s.matting_model else nil,
          }
        end
        function hooks.bake_size(p, ctx)
          return assert(prism.ml.input_size(request()))
        end
        function hooks.bake(input, p, ctx)
          assert(not pcall(function() return prism.ml.settings.colour end), "unknown settings fail")
          assert(not pcall(function() prism.ml.settings.matting = true end), "settings are read-only")
          return { mask = assert(prism.ml.run(input, request())) }
        end
        return hooks
        "#,
        Some(fake),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    let read = |host: &prism_core::tool::HostValuesRead| host.settings().collect::<Vec<_>>();
    let size = value(def.callbacks.bake_size(&def.default_params(), &ctx()));
    assert_eq!(
        read(&size.host),
        [MlSetting::SecondPass, MlSetting::Matting],
        "matting is off, so its model is never read"
    );
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: Default::default(),
    };
    let baked = pollster::block_on((def.callbacks.bake().unwrap())(cx));
    assert!(baked.value.is_ok());
    assert_eq!(
        read(&baked.host),
        [MlSetting::SecondPass, MlSetting::Matting]
    );
    let mut expected = prism_core::tool::HostValuesRead::default();
    expected.note(MlSetting::SecondPass, MlSettingValue::Flag(true));
    expected.note(MlSetting::Matting, MlSettingValue::Flag(false));
    expected.note_ml_run(prism_core::host::MlRun {
        request: MlRequest {
            model: Some("fake.subject".into()),
            quality: prism_core::host::MlQuality::Best,
            second_pass: true,
            matting: None,
        },
        input: input().size,
        chose: MlChoice {
            model: "fake.subject".into(),
            matting: MattingChoice::NotAsked,
        },
    });
    assert_eq!(
        baked.host, expected,
        "the settings it read and the model the host ran for its request"
    );
}

#[test]
fn a_request_without_a_model_reads_the_hosts_subject_model_setting() {
    let fake: Arc<dyn Ml> = Arc::new(FakeMl::instant());
    let def = limited(
        "t.default_model",
        "return { bake = function(input) return { mask = assert(prism.ml.run(input)) } end }",
        Some(fake),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel: Default::default(),
    };
    let baked = pollster::block_on((def.callbacks.bake().unwrap())(cx));
    assert_eq!(
        baked.host.settings().collect::<Vec<_>>(),
        [MlSetting::SubjectModel]
    );
}

#[test]
fn bake_returns_its_images_as_the_tools_blobs() {
    let def = tool(
        "t.bake",
        r#"
        return { bake = function(input, p, ctx)
          local w, h = input:size()
          assert(w == 4 and h == 2 and input:channels() == 4)
          assert(ctx.render_px_per_source_px == 0.5 and p.model == "a")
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
    assert_eq!(
        (name.as_str(), b.width, b.height, b.channels),
        ("mask", 4, 2, 1)
    );
    assert_eq!(
        b.data,
        BlobData::U8(vec![0, 64, 128, 191, 0, 64, 128, 191]),
        "u8 by default: x / 4 quantised to 1/255"
    );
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
          local copy = prism.blob(2, 1, 2, "f32")
          for y, row in f:rows() do copy:set_row(y, row) end
          assert(copy:get(1, 0) == 3)
          local small = prism.resize(input, 1, 1)
          local r, g = small:get(0, 0)
          assert(math.abs(r - 0.375) < 1e-6 and math.abs(g - 0.25) < 1e-6, r .. " " .. g)
          local flat = prism.blur(prism.resize(small, 5, 5), 2)
          assert(math.abs(flat:get(2, 2) - 0.375) < 1e-6)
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
        (
            "return { amount = prism.blob(1, 1, 1) }",
            "`amount` is not a blob param",
        ),
        ("return { mask = 1 }", "`mask` must be an image"),
        ("return { mask = prism.blob(1, 1, 5) }", "channels must be"),
        (
            "return { mask = prism.blob(0, 1, 1) }",
            "tool.luau:2: width must be",
        ),
        ("error('nope')", "tool.luau:2: nope"),
    ];
    for (body, want) in cases {
        let src = format!("return {{ bake = function(input)\n{body}\nend }}");
        let def = tool("t.bad_bake", &src).unwrap();
        let e = bake(&def).unwrap_err();
        assert!(e.contains(want), "{body}: {e}");
    }
}

#[test]
fn bake_functions_work_only_in_bake() {
    let def = tool(
        "t.outside",
        r#"
        local ok, e = pcall(prism.blob, 1, 1, 1)
        assert(not ok and tostring(e):find("prism.blob is only available in probe and bake"), e)
        return {
          reach = function()
            local ok, e = pcall(prism.ml.run, nil)
            assert(not ok and tostring(e):find("prism.ml.run is only available in bake"), e)
            ok, e = pcall(function() return prism.ml.settings.matting end)
            assert(not ok and tostring(e):find("prism.ml.settings is only available in bake"), e)
            ok, e = pcall(prism.ml.models, "subject")
            assert(not ok and tostring(e):find("only available in bake"), e)
            return { render_px = 1 }
          end,
          bake = function(input) return {} end,
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        render_px(
            def.callbacks
                .reach(Caller::Plan, &def.default_params(), &ctx(), "p")
        ),
        1.0
    );
    assert_eq!(bake(&def).unwrap(), vec![]);
}

#[test]
fn ml_without_models_returns_nil_and_why() {
    let def = limited(
        "t.no_ml",
        r#"
        return { bake = function(input)
          assert(#prism.ml.models("subject") == 0 and #prism.ml.models("matting") == 0)
          local m, e = prism.ml.run(input)
          assert(m == nil and e == "no subject model installed", e)
          assert(prism.ml.settings.matting == false and prism.ml.settings.matting_model == nil, "no host, default settings")
          assert(not pcall(prism.ml.models, "depth"), "unknown kinds fail")
          return {}
        end }
        "#,
        None,
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    bake(&def).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn ml_runs_the_model_alone_when_the_request_names_no_stage() {
    let ml: Arc<dyn Ml> = Arc::new(FakeMl::instant());
    let def = limited(
        "t.ml",
        r#"
        return { bake = function(input)
          local ids = prism.ml.models("subject")
          assert(#ids == 1 and ids[1] == "fake.subject")
          local m = assert(prism.ml.run(input))
          assert(m:channels() == 1 and select(1, m:size()) == 4)
          local none, e = prism.ml.run(input, { model = "other" })
          assert(none == nil and e:find("not installed"), e)
          assert(not pcall(prism.ml.run, input, { quality = "huge" }))
          assert(not pcall(prism.ml.run, input, { colour = 1 }))
          assert(not pcall(prism.ml.run, prism.blob(4, 2, 1)), "needs RGBA")
          return { mask = m }
        end }
        "#,
        Some(ml),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    let blobs = bake(&def).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        blobs[0].1.data,
        BlobData::U8(vec![0, 0, 255, 255, 0, 0, 255, 255])
    );
}

#[test]
fn host_calls_dont_count_toward_the_bake_budget() {
    let limit = Steps(10_000);
    let ml: Arc<dyn Ml> = Arc::new(FakeMl::that_runs(|| {
        std::thread::sleep(Duration::from_millis(300))
    }));
    let def = limited(
        "t.clock",
        r#"
        return { bake = function(input)
          local m = assert(prism.ml.run(input))
          m = assert(prism.ml.run(input, { matting = true }))
          return { mask = m }
        end }
        "#,
        Some(ml.clone()),
        limit,
        BAKE_BUFFERS,
    );
    bake(&def).unwrap_or_else(|e| panic!("{e}"));
    let slow = limited(
        "t.clock_slow",
        r#"
        return { bake = function(input)
          prism.ml.run(input)
          while true do end
        end }
        "#,
        Some(ml),
        limit,
        BAKE_BUFFERS,
    );
    let e = bake(&slow).unwrap_err();
    assert!(e.contains("ran past its budget of 10000 steps"), "{e}");
}

fn error_of_a_bake_cancelled_before(the_rest: &str) -> String {
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancels = {
        let cancel = cancel.clone();
        FakeMl::that_runs(move || cancel.store(true, std::sync::atomic::Ordering::Relaxed))
    };
    let def = limited(
        "t.cancel",
        &format!("return {{ bake = function(input) prism.ml.run(input); {the_rest} end }}"),
        Some(Arc::new(cancels)),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    let cx = BakeCtx {
        input: input(),
        working: WorkingSpace::default(),
        ctx: ctx(),
        params: def.default_params(),
        cancel,
    };
    pollster::block_on((def.callbacks.bake().unwrap())(cx))
        .value
        .unwrap_err()
}

#[test]
fn a_cancelled_bake_stops() {
    let e = error_of_a_bake_cancelled_before("while true do end");
    assert!(e.contains("cancelled"), "{e}");
}

#[test]
fn bake_limits_stop_runaway_scripts() {
    let def = limited(
        "t.bake_time",
        "return { bake = function() while true do end end }",
        None,
        Steps(50_000),
        BAKE_BUFFERS,
    );
    assert!(
        bake(&def)
            .unwrap_err()
            .contains("ran past its budget of 50000 steps")
    );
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
    let budget = |id: &str, body: &str| {
        let src = format!("return {{ bake = function()\n{body}\nreturn {{}}\nend }}");
        limited(id, &src, None, BAKE_STEPS, 1 << 20)
    };
    let dropped = budget(
        "t.bake_dropped",
        "for i = 1, 20 do local b = prism.blob(256, 256, 2) end",
    );
    for _ in 0..2 {
        bake(&dropped).unwrap_or_else(|e| panic!("{e}"));
    }
    let kept = budget(
        "t.bake_kept",
        "local keep = {}\nfor i = 1, 3 do keep[i] = prism.blob(256, 256, 2) end",
    );
    let e = bake(&kept).unwrap_err();
    assert!(e.contains("images would use more than 1 MB"), "{e}");
}

#[test]
fn a_bake_doesnt_hold_up_the_other_hooks() {
    let (started, bake_started) = std::sync::mpsc::channel();
    let (finish_the_bake, may_finish) = std::sync::mpsc::channel::<()>();
    let may_finish = Mutex::new(may_finish);
    let ml: Arc<dyn Ml> = Arc::new(FakeMl::that_runs(move || {
        started.send(()).unwrap();
        may_finish.lock().unwrap().recv().unwrap();
    }));
    let def = &limited(
        "t.parallel",
        r#"return {
          reach = function() return { render_px = 2 } end,
          bake = function(input) assert(prism.ml.run(input)); return {} end,
        }"#,
        Some(ml),
        BAKE_STEPS,
        BAKE_BUFFERS,
    );
    std::thread::scope(move |s| {
        let running = s.spawn(move || bake(def));
        bake_started
            .recv_timeout(Duration::from_secs(5))
            .expect("the bake runs");
        let (answer, answered) = std::sync::mpsc::channel();
        s.spawn(move || {
            let reach = def
                .callbacks
                .reach(Caller::Plan, &def.default_params(), &ctx(), "p");
            let _ = answer.send(render_px(reach));
        });
        let while_the_bake_ran = answered.recv_timeout(Duration::from_secs(5));
        finish_the_bake.send(()).unwrap();
        running.join().unwrap().unwrap();
        assert_eq!(while_the_bake_ran, Ok(2.0));
    });
}

use prism_core::tool::ProbeValue;

fn text(p: &Params) -> String {
    match p.at(param_path!("model")) {
        Some(ParamValue::Text(s)) => s.clone(),
        v => panic!("model is {v:?}"),
    }
}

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
    let fp = def
        .callbacks
        .frame_probe()
        .expect("probe becomes the frame probe");
    let p = def.default_params();
    let on = p.clone().with("on", true);
    assert!(!value(fp.needed(&p, &ctx())) && value(fp.needed(&on, &ctx())));
    let v = fp.compute(&p, &probe_ctx(no_image())).value.unwrap();
    assert_eq!(
        v,
        ProbeValue {
            stat: [7.0, 0.0, 0.0, 0.0],
            data: vec![]
        }
    );
    let v = fp.compute(&on, &probe_ctx(input())).value.unwrap();
    assert_eq!(v.stat, [4.0, 2.0, 0.75, 0.1]);
    assert_eq!(
        v.data,
        [1.0, 2.0, f32::INFINITY],
        "numbers pass as they are"
    );
}

#[test]
fn bake_size_records_the_param_paths_it_read() {
    let def = tool(
        "t.size_reads",
        "return { bake_size = function(p) return p.amount > 0 and 512 or 256 end }",
    )
    .unwrap();
    let size = value(def.callbacks.bake_size(&def.default_params(), &ctx()));
    assert_eq!(
        size.reads,
        prism_core::tool::ParamReads::Paths(vec![param_path!("amount").clone()])
    );
}

#[test]
fn a_probe_records_the_param_paths_it_read() {
    let paths = |src: &str| {
        let def = tool("t.reads", src).unwrap();
        let fp = def.callbacks.frame_probe().unwrap().clone();
        match fp
            .compute(&def.default_params(), &probe_ctx(no_image()))
            .reads
        {
            prism_core::tool::ParamReads::Paths(paths) => {
                Some(paths.iter().map(ToString::to_string).collect::<Vec<_>>())
            }
            prism_core::tool::ParamReads::Everything => None,
        }
    };
    let fields = "return { probe = function(p) local _ = p.band.hue + p.amount + p.amount; return { 0 } end }";
    assert_eq!(
        paths(fields),
        Some(vec!["amount".into(), "band.hue".into()]),
        "a struct's fields are read one by one"
    );
    let whole_struct = "return { probe = function(p) for k, v in p.band do end return { 0 } end }";
    assert_eq!(paths(whole_struct), Some(vec!["band".into()]));
    assert_eq!(
        paths("return { probe = function(p) return { 0 } end }"),
        Some(vec![])
    );
    let iterates = "return { probe = function(p) for k, v in p do end return { 0 } end }";
    assert_eq!(
        paths(iterates),
        None,
        "a probe that walks every param reads all of them"
    );
    let writes = "return { probe = function(p) p.amount = 1; return { 0 } end }";
    let def = tool("t.reads_write", writes).unwrap();
    let fp = def.callbacks.frame_probe().unwrap().clone();
    let e = fp
        .compute(&def.default_params(), &probe_ctx(no_image()))
        .value
        .unwrap_err();
    assert!(e.reason.contains("params are read-only"), "{e}");
}

#[test]
fn probe_has_the_image_helpers_and_a_longer_limit() {
    let def = tool(
        "t.probe_images",
        r#"
        local hooks = {}
        function hooks.probe(p, ctx, img)
          local ok, e = pcall(prism.ml.run, img)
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
          local h = prism.max_filter(red, 1)
          assert(h:get(1, 0) == 0.5 and h:get(0, 0) == 0.25 and h:channels() == 1)
          for name, filter in { min_filter = prism.min_filter, max_filter = prism.max_filter } do
            local ok, e = pcall(filter, red, -1)
            assert(not ok and tostring(e):find("radius"), e)
            ok, e = pcall(filter, 1, 1)
            assert(not ok and tostring(e):find("prism." .. name, 1, true), e)
          end
          if p.forever then
            while true do end
          end
          return { m:get(1, 0), m:get(3, 1), select('#', m:get(0, 0)), m:channels() }
        end
        return hooks
        "#,
    )
    .unwrap();
    let fp = def.callbacks.frame_probe().unwrap();
    let v = fp
        .compute(&def.default_params(), &probe_ctx(input()))
        .value
        .unwrap();
    assert_eq!(
        v.stat,
        [0.0, 0.5, 1.0, 1.0],
        "red is x / 4, so a 3×3 minimum is its leftmost column's"
    );
    let over = fp
        .compute(
            &def.default_params().with("forever", true),
            &probe_ctx(input()),
        )
        .value;
    let budget = format!("ran past its budget of {} steps", PROBE_STEPS.0);
    assert!(
        over.is_err_and(|e| e.reason.contains(&budget)),
        "a probe past its budget fails instead of returning zeros"
    );
}

#[test]
fn probe_without_probe_needed_always_gets_the_frame() {
    let def = tool(
        "t.probe_always",
        "return { probe = function(p, ctx, img) return { if img then 1 else 0 } end }",
    )
    .unwrap();
    let fp = def.callbacks.frame_probe().unwrap();
    assert!(value(fp.needed(&def.default_params(), &ctx())));
    assert_eq!(
        fp.compute(&def.default_params(), &probe_ctx(input()))
            .value
            .unwrap()
            .stat[0],
        1.0
    );
}

#[test]
fn a_bad_probe_fails_with_its_error() {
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
        let def = tool(
            &id,
            &format!("return {{ probe = function(p, ctx, img) {body} end }}"),
        )
        .unwrap();
        let fp = def.callbacks.frame_probe().unwrap();
        let failed = fp.compute(&def.default_params(), &probe_ctx(input())).value;
        assert!(
            failed.as_ref().is_err_and(|e| e.reason.contains(why)),
            "{body}: {failed:?}"
        );
    }
    let e = tool(
        "t.needed_alone",
        "return { probe_needed = function() return true end }",
    )
    .unwrap_err();
    assert!(e.contains("`probe_needed` without `probe`"), "{e}");
    let e = tool("t.frame_probe", "return { frame_probe = function() end }").unwrap_err();
    assert!(e.contains("it is `probe` in Luau"), "{e}");
}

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
    let status = |p: &Params, probe: Option<&ProbeValue>| {
        def.callbacks.status(Caller::Plan, p, &ctx(), probe)
    };
    let p = def.default_params();
    assert_eq!(value(status(&p, None)).as_deref(), Some("no probe"));
    assert_eq!(
        value(status(&p.clone().with("on", true), None)),
        None,
        "nil is no status"
    );
    let v = ProbeValue {
        stat: [0.5, 2.0, 0.0, 0.0],
        data: vec![3.0, 4.0],
    };
    assert_eq!(
        value(status(&p, Some(&v))).as_deref(),
        Some("0.5 2 0 0 / 4"),
        "the stat, not the data"
    );
    let e = failure(status(&p, Some(&[0.0, 0.0, 0.0, 1.0].into())));
    assert!(e.contains("attempt to perform arithmetic"), "{e}");
    let e = failure(status(&p, Some(&[0.0, 0.0, 0.0, 2.0].into())));
    assert!(e.contains("expected a string or nil"), "{e}");
}

#[test]
fn status_and_pick_have_the_hook_budget() {
    let def = tool(
        "t.slow_status",
        "return { status = function() while true do end end, pick = function() while true do end end }",
    )
    .unwrap();
    let p = def.default_params();
    let budget = format!("ran past its budget of {} steps", HOOK_STEPS.0);
    assert!(failure(def.callbacks.status(Caller::Plan, &p, &ctx(), None)).contains(&budget));
    assert!(failure(def.pick(Caller::Plan, &p, &ctx(), [0.2; 3], false)).contains(&budget));
}

#[test]
fn pick_returns_checked_writes_or_a_message() {
    let def = tool(
        "t.pick",
        r#"
        return { pick = function(p, ctx, xyz, raw)
          if xyz.y < 0.01 then return nil, "Too dark to pick" end
          if xyz.y > 0.9 then return nil end
          if xyz.y > 0.8 then return { nope = 1 } end
          if xyz.y > 0.7 then return { amount = 3 } end
          return { amount = prism.clamped("amount", xyz.x - xyz.z), on = raw }
        end }
        "#,
    )
    .unwrap();
    let pick = |p: &Params, xyz: [f32; 3], raw: bool| def.pick(Caller::Plan, p, &ctx(), xyz, raw);
    let p = def.default_params().with("count", 3);
    let r = value(pick(&p, [0.5, 0.3, 0.25], true));
    assert_eq!(r.message, None);
    let key = prism_core::ParamPath::key;
    let writes = ParamWrites::new()
        .with(key("amount"), 0.25f32)
        .with(key("on"), true);
    assert_eq!(r.writes, writes, "only what the pick wrote, in path order");
    let clamped = value(pick(&p, [5.0, 0.3, 0.0], false)).writes;
    assert_eq!(
        clamped,
        ParamWrites::new()
            .with(key("amount"), 1.0f32)
            .with(key("on"), false)
    );
    assert_eq!(
        value(pick(&p, [0.5, 0.001, 0.5], false)),
        Picked {
            writes: ParamWrites::new(),
            message: Some("Too dark to pick".into())
        }
    );
    assert_eq!(value(pick(&p, [0.5, 0.95, 0.5], false)), Picked::default());
    let e = failure(pick(&p, [0.5, 0.85, 0.5], false));
    assert!(
        e.contains("nope"),
        "writes that don't check out are a failure: {e}"
    );
    let e = failure(pick(&p, [0.5, 0.75, 0.5], false));
    assert!(e.contains("`amount`: 3 is outside -1..=1"), "{e}");
}

const LENS_READER: &str = r#"
return { drag = function(p, ctx, id, at)
  if id == "profile" then
    local pr = ctx.lens_profile
    return { model = if pr then pr.lens .. "/" .. pr.k.x .. "," .. pr.k.y .. "," .. pr.k.z .. "/" .. tostring(pr.imported) else "none" }
  elseif id == "shading" then
    local s = ctx.shading
    if s then
      local g = s.grids[2]
      return { model = table.concat({ s.period.x, s.period.y, #s.grids, g.points.x, g.points.y, g.origin.x,
        g.spacing.y, #g.gains, g.gains[2] }, " ") }
    end
    return { model = "none" }
  elseif id == "same" then
    return { model = tostring(rawequal(ctx.shading, ctx.shading)) }
  elseif id == "meta" then
    return { model = tostring(getmetatable(ctx)) }
  elseif id == "write" then
    ctx.shading.period = vector.one
  end
  return nil
end }
"#;

#[test]
fn ctx_lens_data_is_converted_once_on_first_read() {
    use prism_core::io::{GainGrid, GainMap, LensInfo};
    use std::sync::atomic::AtomicUsize;
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let host = Host {
        ml: None,
        lens_profiles: Some(Arc::new(move |ctx| {
            counted.fetch_add(1, Ordering::Relaxed);
            let lens = ctx.lens.as_ref()?;
            Some(LensProfile {
                lens: format!("{} lens", lens.camera_model),
                k: [-0.25, 0.5, 0.0],
                imported: true,
            })
        })),
    };
    let mut def = needing(
        unattached("t.lens", LENS_READER).unwrap(),
        &[HostCapability::LensProfiles],
    );
    attach(&mut def, &host).unwrap();
    let read = |c: &Ctx, id: &str| {
        let mut p = def.default_params();
        value(def.drag(Caller::Plan, &mut p, c, id, Pt::new(0.0, 0.0)));
        text(&p)
    };

    let plain = ctx();
    for id in ["profile", "shading"] {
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
    let grid = |n: u32, g: f32| {
        GainGrid::new([n, 2], [0.0, 0.0], [0.5, 1.0], vec![g; n as usize * 2]).unwrap()
    };
    c.shading = Some(Arc::new(
        GainMap::new([2, 1], vec![grid(2, 1.0), grid(3, 1.5)]).unwrap(),
    ));
    assert_eq!(read(&c, "profile"), "Cam lens/-0.25,0.5,0/true");
    assert_eq!(read(&c, "profile"), "Cam lens/-0.25,0.5,0/true");
    assert_eq!(
        lookups.load(Ordering::Relaxed),
        1,
        "the lookup runs once per ctx"
    );
    assert_eq!(read(&c, "shading"), "2 1 2 3 2 0 1 6 1.5");
    assert_eq!(read(&c, "same"), "true", "a field once read is kept");
    assert_eq!(read(&c, "meta"), "false", "the metatable is hidden");
    let e = failure(def.drag(
        Caller::Plan,
        &mut def.default_params(),
        &c,
        "write",
        Pt::new(0.0, 0.0),
    ));
    assert!(e.contains("readonly"), "{e}");
}

#[test]
fn ctx_knows_the_focal_length_in_sensor_diagonals_as_shaders_do() {
    use prism_core::io::{LensInfo, focal_per_sensor_diagonal};
    let def = tool(
        "t.focal",
        "return { drag = function(p, ctx) return { model = tostring(ctx.focal_per_sensor_diagonal) } end }",
    )
    .unwrap();
    let read = |c: &Ctx| {
        let mut p = def.default_params();
        value(def.drag(Caller::Plan, &mut p, c, "x", Pt::new(0.0, 0.0)));
        text(&p).parse::<f64>().expect("a number")
    };
    let lens = LensInfo {
        focal_length: Some(50.0),
        crop_factor: Some(1.5),
        ..LensInfo::default()
    };
    let mut with_lens = ctx();
    with_lens.lens = Some(Arc::new(lens.clone()));
    assert_eq!(
        read(&with_lens),
        f64::from(focal_per_sensor_diagonal(Some(&lens)))
    );
    assert_eq!(read(&ctx()), 0.0, "unknown without a lens");
}

#[test]
fn a_slow_lens_profile_lookup_is_not_charged_to_the_hook() {
    use prism_core::io::LensInfo;
    let host = Host {
        ml: None,
        lens_profiles: Some(Arc::new(|_| {
            std::thread::sleep(Duration::from_millis(50));
            Some(LensProfile {
                lens: "Slow".into(),
                k: [-0.25, 0.0, 0.0],
                imported: false,
            })
        })),
    };
    let src = r#"return { drag = function(p, ctx)
      local pr = ctx.lens_profile
      local n = 0
      for i = 1, 10000 do n += i end
      return { model = if pr then pr.lens .. "/" .. pr.k.x .. "/" .. n else "none" }
    end }"#;
    let mut def = needing(
        unattached("t.lens_slow", src).unwrap(),
        &[HostCapability::LensProfiles],
    );
    attach(&mut def, &host).unwrap();
    let mut c = ctx();
    c.lens = Some(Arc::new(LensInfo {
        lens_model: "50mm".into(),
        ..LensInfo::default()
    }));
    let mut p = def.default_params();
    value(def.drag(Caller::Plan, &mut p, &c, "profile", Pt::new(0.0, 0.0)));
    assert_eq!(text(&p), "Slow/-0.25/50005000");
}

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
          if id == "mul" then return { matrix = prism.mat3_mul(A, B) }
          elseif id == "inverse" then return { matrix = prism.mat3_inverse(A) }
          elseif id == "singular" then return { on = prism.mat3_inverse({ { 1, 2, 3 }, { 2, 4, 6 }, { 0, 0, 1 } }) == nil
            and prism.solve3({ { 1, 2, 3 }, { 2, 4, 6 }, { 0, 0, 1 } }, { 1, 2, 3 }) == nil }
          elseif id == "solve" then return { matrix = { prism.solve3(A, { 1, -2, 0.5 }), { 0, 0, 0 }, { 0, 0, 0 } } }
          elseif id == "bradford" then
            local x, y = prism.cct_to_xy(3200, 12)
            return { matrix = prism.bradford(x, y, 0.3127, 0.329) }
          elseif id == "cct" then
            local x, y = prism.cct_to_xy(4300, -6)
            local k, t = prism.xy_to_cct(x, y)
            return { matrix = { { x, y, 0 }, { k, t, 0 }, { 0, 0, 0 } } }
          else
            local ok, e = pcall(prism[string.sub(id, 5)], table.unpack(at.x == 1 and { { { 1, 2 } } }
              or at.x == 2 and { { { 1, 0 / 0, 0 }, { 0, 1, 0 }, { 0, 0, 1 } } }
              or { 0.3, 0, 0.3, 0.3 }))
            return { model = if ok then "ok" else tostring(e) }
          end
        end }
        "#,
    )
    .unwrap();
    let run = |id: &str, x: f32| {
        let mut p = def.default_params();
        value(def.drag(Caller::Plan, &mut p, &ctx(), id, Pt::new(x, 0.0)));
        p
    };
    let m = |id: &str| run(id, 0.0).at_as::<Mat3>(param_path!("matrix")).unwrap();
    let a = Mat3([[2.0, 1.0, 0.5], [-1.0, 3.0, 0.25], [0.5, 0.125, 4.0]]);
    let b = Mat3([[0.3, -1.0, 2.0], [1.0, 0.5, 0.0], [0.0, 2.0, 1.5]]);
    assert_eq!(m("mul"), a.mul(&b));
    assert_eq!(m("inverse"), a.inverse().unwrap());
    assert_eq!(m("solve").0[0], a.solve([1.0, -2.0, 0.5]).unwrap());
    assert_eq!(
        run("singular", 0.0).at_as::<bool>(param_path!("on")),
        Some(true)
    );
    let w = Cct {
        kelvin: 3200.0,
        tint: 12.0,
    }
    .xy();
    assert_eq!(m("bradford"), bradford(w, Chromaticity::new(0.3127, 0.329)));
    let xy = Cct {
        kelvin: 4300.0,
        tint: -6.0,
    }
    .xy();
    let back = Cct::from_xy(xy).unwrap();
    assert_eq!(
        m("cct").0[..2],
        [[xy.x, xy.y, 0.0], [back.kelvin, back.tint, 0.0]]
    );
    let why = |id: &str, x: f32| text(&run(id, x));
    assert!(why("bad mat3_mul", 1.0).contains("a must be a matrix (3 rows of 3 numbers)"));
    assert!(why("bad mat3_inverse", 2.0).contains("m row 1 must be a finite number"));
    let w = why("bad bradford", 3.0);
    assert!(w.contains("from: y must be above 0"), "{w}");
}

#[test]
fn attaching_fails_when_the_host_lacks_a_capability_the_tool_needs() {
    let mut def = needing(
        unattached("t.needs_ml", "return {}").unwrap(),
        &[HostCapability::Ml],
    );
    let e = attach(&mut def, &Host::without_capabilities()).unwrap_err();
    assert!(e.contains("needs the host's `ml`"), "{e}");
}

#[test]
fn a_capability_the_tool_does_not_declare_is_an_error_when_used() {
    use prism_core::io::LensInfo;
    let host = Host {
        ml: Some(Arc::new(|_| None)),
        lens_profiles: Some(Arc::new(|_| None)),
    };
    let mut def = unattached(
        "t.undeclared",
        "return { drag = function(p, ctx) local _ = ctx.lens_profile return nil end }",
    )
    .unwrap();
    attach(&mut def, &host).unwrap();
    let mut c = ctx();
    c.lens = Some(Arc::new(LensInfo::default()));
    let e = failure(def.drag(
        Caller::Plan,
        &mut def.default_params(),
        &c,
        "x",
        Pt::new(0.0, 0.0),
    ));
    assert!(e.contains("does not list `lens_profiles`"), "{e}");
    let mut def = unattached(
        "t.undeclared_ml",
        "return { bake_size = function() return prism.ml.input_size({ model = 'm' }) end }",
    )
    .unwrap();
    attach(&mut def, &host).unwrap();
    let e = failure(def.callbacks.bake_size(&def.default_params(), &ctx()));
    assert!(e.contains("does not list `ml`"), "{e}");
}

#[test]
fn the_host_type_declarations_compile_and_name_every_hook() {
    let declarations = host_types::declarations();
    mlua::Lua::new()
        .load(declarations)
        .exec()
        .expect("the declarations are valid Luau");
    for hook in Hook::ALL {
        assert!(
            declarations.contains(&format!("{}: (", hook.name())),
            "Hooks<P> declares `{}`",
            hook.name()
        );
    }
}

fn pool_vm() -> Vm {
    let def = tool(
        "t.pool",
        "return { reach = function() return { render_px = 1 } end }",
    )
    .unwrap();
    load_hooks(&def, &Compiled::of(def.luau.as_ref().unwrap())).unwrap()
}

struct ToldToWait<W> {
    which: W,
    waits: std::sync::mpsc::Sender<()>,
}

impl<W: WhichVm> WhichVm for ToldToWait<W> {
    fn pick(&self, st: &PoolState) -> Pick {
        let pick = self.which.pick(st);
        if matches!(pick, Pick::Wait) {
            let _ = self.waits.send(());
        }
        pick
    }
}

fn leased_numbers(leases: &[VmLease<'_>]) -> Vec<usize> {
    leases.iter().map(|l| l.number.0).collect()
}

#[test]
fn the_vm_the_script_was_loaded_into_serves_whichever_thread_calls_first() {
    let pool = &std::thread::spawn(|| Pool::new(pool_vm())).join().unwrap();
    let first = pool
        .lease(AnyVm, || unreachable!("the loaded VM is idle"))
        .unwrap();
    assert_eq!(first.number, VmNumber(0));
}

#[test]
fn a_returned_vm_wakes_the_any_vm_waiter_even_when_a_numbered_waiter_waits_too() {
    let pool = &Pool::new(pool_vm());
    let mut leases: Vec<VmLease<'_>> = (0..MAX_VMS)
        .map(|_| pool.lease(AnyVm, || Ok(pool_vm())).unwrap())
        .collect();
    assert_eq!(leased_numbers(&leases), (0..MAX_VMS).collect::<Vec<_>>());
    let (ran, any_ran) = std::sync::mpsc::channel();
    let (waits, waiting) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let which = ToldToWait {
            which: VmNumber(1),
            waits: waits.clone(),
        };
        let numbered = s.spawn(move || {
            pool.lease(which, || unreachable!("a numbered lease never loads"))
                .map(|l| l.number)
        });
        let which = ToldToWait {
            which: AnyVm,
            waits,
        };
        s.spawn(move || {
            let lease = pool
                .lease(which, || unreachable!("every slot is taken"))
                .unwrap();
            ran.send(lease.number).unwrap();
        });
        for _ in 0..2 {
            waiting.recv().unwrap();
        }
        let zero = leases.remove(0);
        drop(zero);
        assert_eq!(
            any_ran.recv_timeout(Duration::from_secs(5)),
            Ok(VmNumber(0)),
            "the any-VM waiter ran on VM 0"
        );
        drop(leases);
        assert_eq!(numbered.join().unwrap().unwrap(), VmNumber(1));
    });
}

#[test]
fn a_load_that_panics_leaves_its_number_empty_and_wakes_whoever_waits_for_it() {
    let pool = &Pool::new(pool_vm());
    let first = pool.lease(AnyVm, || Ok(pool_vm())).unwrap();
    assert_eq!(first.number, VmNumber(0));
    let (panic_now, panicking) = std::sync::mpsc::channel::<()>();
    let (loads, loading) = std::sync::mpsc::channel();
    let (waits, waiting) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let loader = s.spawn(move || {
            let _ = pool.lease(AnyVm, move || {
                loads.send(()).unwrap();
                panicking.recv().unwrap();
                panic!("the script loader crashed")
            });
        });
        loading.recv().unwrap();
        let which = ToldToWait {
            which: VmNumber(1),
            waits,
        };
        let waiter = s.spawn(move || {
            pool.lease(which, || unreachable!("a numbered lease never loads"))
                .map(|l| l.number)
        });
        waiting.recv().unwrap();
        panic_now.send(()).unwrap();
        assert!(loader.join().is_err(), "the load panicked");
        assert!(
            matches!(
                waiter.join().unwrap(),
                Err(LeaseRefused::NeverLoaded(VmNumber(1)))
            ),
            "the waiter woke to an empty number"
        );
    });
    let refill = pool.lease(AnyVm, || Ok(pool_vm())).unwrap();
    assert_eq!(refill.number, VmNumber(1), "a later load fills it");
    drop(first);
}

#[test]
fn a_failed_load_leaves_its_number_empty_while_a_concurrent_load_keeps_its_own() {
    let pool = &Pool::new(pool_vm());
    let first = pool.lease(AnyVm, || Ok(pool_vm())).unwrap();
    assert_eq!(first.number, VmNumber(0));
    let (fail_now, failing) = std::sync::mpsc::channel::<()>();
    let (loads, loading) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let failed = s.spawn(move || {
            pool.lease(AnyVm, move || {
                loads.send(()).unwrap();
                failing.recv().unwrap();
                Err("broken".into())
            })
            .map(|l| l.number)
        });
        loading.recv().unwrap();
        let later = pool.lease(AnyVm, || Ok(pool_vm())).unwrap();
        assert_eq!(
            later.number,
            VmNumber(2),
            "the next load takes the next free number"
        );
        fail_now.send(()).unwrap();
        assert!(matches!(
            failed.join().unwrap(),
            Err(LeaseRefused::DidNotLoad(_))
        ));
        drop(later);
        let pinned = pool
            .lease(VmNumber(2), || unreachable!("VM 2 is loaded"))
            .unwrap();
        assert_eq!(pinned.number, VmNumber(2), "VM 2 keeps its number");
        assert!(matches!(
            pool.lease(VmNumber(1), || unreachable!()),
            Err(LeaseRefused::NeverLoaded(VmNumber(1)))
        ));
        let refill = pool.lease(AnyVm, || Ok(pool_vm())).unwrap();
        assert_eq!(
            refill.number,
            VmNumber(1),
            "a later load fills the empty number"
        );
    });
    drop(first);
}

#[test]
fn the_type_of_hue_zones_names_every_shape() {
    let declared = crate::host_types::declarations();
    for shape in HueZonesShape::ALL {
        assert!(
            declared.contains(&format!("\"{}\"", shape.key())),
            "no {shape:?} in the declared types"
        );
    }
}
