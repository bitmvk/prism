use super::{Editing, SIZE, assert_same_pixels, package, source_px};
use prism_core::geom::{Rect, Size};
use prism_core::registry::{DeviceLimits, Registry};
use prism_core::render::Render;
use prism_core::tool::{Caller, Ctx, HookFault, Length, ToolDef};
use prism_core::{Params, RenderRequest, RenderScale};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const AMOUNTS: &str = "[[params]]\nkey = \"spread\"\nlabel = \"Spread\"\n\
     kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } }\n\
     [[params]]\nkey = \"gain\"\nlabel = \"Gain\"\n\
     kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } }\n";
const SPREADS: &str = "fn run(ctx: PassCtx, p: Params) -> vec4f { \
     return 0.5 * (core_load(core_input, ctx.px - vec2i(4, 0)) + core_load(core_input, ctx.px + vec2i(4, 0))); }";
const DOUBLES: &str = "fn run(ctx: PassCtx, p: Params, spread: texture_2d<f32>) -> vec4f { \
     return 2.0 * core_load(spread, ctx.px); }";
const ADDS: &str = "fn run(ctx: PassCtx, p: Params, spread: texture_2d<f32>, doubled: texture_2d<f32>) -> vec4f { \
     let source = textureLoad(core_input, ctx.px, 0).rgb * (1.0 + p.gain); \
     let one_texel = all(textureDimensions(spread) == vec2u(1u)); \
     return vec4f(source + p.spread * core_load(doubled, ctx.px).rgb + abs(core_load(doubled, ctx.px).rgb), select(1.0, 0.5, one_texel)); }";
const SPREAD_REACH_PX: f32 = 4.0;
const PASSES_THAT_ALWAYS_RUN: u32 = 2;
const EVERY_PASS: u32 = 3;

fn spreading_manifest(when: &str) -> String {
    format!(
        "[kind]\ntype = \"filter\"\noutput = \"out\"\n\
         [[kind.passes]]\nname = \"spread\"\nwgsl = \"spread.wgsl\"\n{when}\nreach = {{ hook = true }}\n\
         writes = {{ name = \"spread\", format = \"rgba32f\" }}\n\
         [[kind.passes]]\nname = \"double\"\nwgsl = \"double.wgsl\"\nreads = [\"spread\"]\n\
         writes = {{ name = \"doubled\", format = \"rgba32f\" }}\n\
         [[kind.passes]]\nname = \"add\"\nwgsl = \"add.wgsl\"\nreads = [\"spread\", \"doubled\"]\n\
         writes = {{ name = \"out\", format = \"rgba32f\" }}\n{AMOUNTS}"
    )
}

#[derive(Default)]
struct Asked {
    runs: AtomicU32,
    reach: AtomicU32,
    passes: Mutex<Vec<String>>,
}

fn amount(params: &Params, key: &str) -> f32 {
    params
        .at_as(&prism_core::params::ParamPath::key(key))
        .unwrap()
}

fn spreading_when(
    runs: impl Fn(&Params, &Ctx) -> bool + Send + Sync + 'static,
) -> (ToolDef, Arc<Asked>) {
    let files = [
        ("spread.wgsl", SPREADS),
        ("double.wgsl", DOUBLES),
        ("add.wgsl", ADDS),
    ];
    let manifest = spreading_manifest("when = { hook = true }");
    let mut def = package("test.spread", &manifest, &files).unwrap();
    let asked = Arc::new(Asked::default());
    let (by_runs, by_reach) = (asked.clone(), asked.clone());
    def.callbacks
        .set_runs(Arc::new(move |_, params, ctx, pass| {
            by_runs.runs.fetch_add(1, Relaxed);
            by_runs.passes.lock().unwrap().push(pass.to_string());
            Ok(runs(params, ctx))
        }));
    def.callbacks.set_reach(Arc::new(move |_, _, _, _| {
        by_reach.reach.fetch_add(1, Relaxed);
        Ok(Length::RenderPx(SPREAD_REACH_PX))
    }));
    (def, asked)
}

fn spreading_when_spread() -> (ToolDef, Arc<Asked>) {
    spreading_when(|params, _| amount(params, "spread") > 0.0)
}

fn pixels_at(spread: f32, gain: f32) -> Vec<[f32; 4]> {
    let runs = spread > 0.0;
    (0..SIZE.h)
        .flat_map(|y| (0..SIZE.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [left, right] = [x.saturating_sub(4), (x + 4).min(SIZE.w - 1)];
            let (from_left, from_right) = (source_px(left, y), source_px(right, y));
            let here = source_px(x, y);
            let channel = |c: usize| {
                let doubled = match runs {
                    true => 2.0 * (0.5 * (from_left[c] + from_right[c])),
                    false => 0.0,
                };
                here[c] * (1.0 + gain) + spread * doubled + doubled
            };
            [
                channel(0),
                channel(1),
                channel(2),
                if runs { 1.0 } else { 0.5 },
            ]
        })
        .collect()
}

#[test]
fn a_pass_the_hook_skips_costs_no_dispatch_and_its_readers_see_one_texel_of_zeros() {
    let (def, asked) = spreading_when_spread();
    let mut editing = Editing::with_each("decided-skip", &[def]);
    let before_the_stack = {
        let (def, _) = spreading_when_spread();
        let mut off = Editing::with_each("decided-off", &[def]);
        off.disable(0);
        off.exported().1.dispatches
    };
    editing.set(0, "gain", 0.5f32);
    let (pixels, stats) = editing.exported();
    assert_same_pixels(&pixels, &pixels_at(0.0, 0.5), "skipped");
    assert_eq!(stats.dispatches - before_the_stack, PASSES_THAT_ALWAYS_RUN);
    assert_eq!(asked.reach.load(Relaxed), 0, "a skipped pass has no reach");
    assert!(asked.passes.lock().unwrap().iter().all(|p| p == "spread"));

    editing.set(0, "spread", 0.5f32);
    let (pixels, stats) = editing.exported();
    assert_same_pixels(&pixels, &pixels_at(0.5, 0.5), "run");
    assert_eq!(stats.dispatches - before_the_stack, EVERY_PASS);
    assert!(asked.reach.load(Relaxed) > 0);
}

#[test]
fn a_drag_turns_the_pass_on_and_off_with_the_pixels_of_an_export() {
    let (def, _) = spreading_when_spread();
    let mut editing = Editing::with_each("decided-drag", &[def]);
    for (key, value) in [
        ("gain", 0.1),
        ("gain", 0.2),
        ("spread", 0.5),
        ("spread", 0.75),
        ("gain", 0.3),
        ("spread", 0.0),
        ("gain", 0.4),
        ("spread", 1.0),
        ("spread", 0.0),
        ("spread", 0.25),
    ] {
        editing.set(0, key, value);
        let params = editing.params(0);
        let expected = pixels_at(amount(&params, "spread"), amount(&params, "gain"));
        let at = format!("{key} at {value}");
        assert_same_pixels(&editing.dragging(0).0, &expected, &at);
        assert_same_pixels(&editing.exported().0, &expected, &at);
    }
}

#[test]
fn tiles_ask_once_and_agree_with_one_whole_render() {
    for spread in [0.0f32, 0.5] {
        let (def, asked) = spreading_when_spread();
        let mut editing = Editing::with_each("decided-tiles", &[def]);
        editing.set(0, "gain", 0.25f32);
        editing.set(0, "spread", spread);
        editing.eng.set_max_tile(32);
        let (pixels, stats) = editing.exported();
        assert!(stats.tiles > 1, "{} tiles", stats.tiles);
        assert_same_pixels(&pixels, &pixels_at(spread, 0.25), "tiled");
        assert_eq!(asked.runs.load(Relaxed), 1, "one answer serves every tile");
    }
}

#[test]
fn a_decision_that_reads_the_scale_is_made_again_for_each_scale() {
    let (def, _) = spreading_when(|_, ctx| ctx.scale >= 1.0);
    let mut editing = Editing::with_each("decided-scale", &[def]);
    editing.set(0, "gain", 0.25f32);
    let ran = |scale: f32| {
        let view = RenderRequest::full(RenderScale::new(scale));
        let alpha = |render| editing.rendered(render).0[0][3];
        let shown = alpha(Render::preview(view, &|| false));
        assert_eq!(shown, alpha(Render::export(view)), "at scale {scale}");
        shown == 1.0
    };
    assert_eq!([1.0, 0.5, 1.0, 0.25].map(ran), [true, false, true, false]);
}

fn failure_on_the_row(editing: &Editing) -> Option<String> {
    (editing.eng)
        .remembered_failure(&editing.photo.rec, editing.tools[0])
        .map(|f| f.to_string())
}

#[test]
fn a_failing_runs_hook_leaves_the_tool_out_as_a_failing_reach_does() {
    let (mut def, _) = spreading_when_spread();
    def.callbacks.set_runs(Arc::new(|_, params, _, _| {
        match amount(params, "spread") > 0.5 {
            true => Err("no answer above half".into()),
            false => Ok(true),
        }
    }));
    let mut editing = Editing::with_each("decided-failure", &[def]);
    editing.set(0, "spread", 0.75f32);
    let (pixels, _) = editing.dragging(0);
    let [r, g, b] = source_px(0, 0);
    assert_same_pixels(&pixels[..1], &[[r, g, b, 1.0]], "left out");
    let reason = failure_on_the_row(&editing).expect("the failure is on the tool's row");
    assert!(
        reason.contains("hook `runs` failed: no answer above half"),
        "{reason}"
    );
    editing.set(0, "spread", 0.25f32);
    assert_same_pixels(
        &editing.dragging(0).0,
        &pixels_at(0.25, 0.0),
        "answered again",
    );
    assert_eq!(failure_on_the_row(&editing), None);
}

fn refusal(def: ToolDef) -> String {
    (Registry::new(DeviceLimits::DESKTOP).add_tool(def))
        .expect_err("the tool is refused")
        .to_string()
}

fn copying(passes: &str) -> Result<ToolDef, String> {
    let manifest = format!("[kind]\ntype = \"filter\"\noutput = \"out\"\n{passes}{AMOUNTS}");
    let copy =
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return textureLoad(core_input, ctx.px, 0); }";
    let post = "fn run(ctx: PassCtx, p: Params, t: texture_2d<f32>) -> vec4f { return core_load(t, ctx.px); }";
    let pixel = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return vec4f(); }";
    let files = [
        ("copy.wgsl", copy),
        ("post.wgsl", post),
        ("pixel.wgsl", pixel),
    ];
    package("test.copying", &manifest, &files).map_err(|e| e.to_string())
}

fn copy_pass(writes: &str, extra: &str) -> String {
    format!(
        "[[kind.passes]]\nname = \"{writes}\"\nwgsl = \"copy.wgsl\"\n{extra}\n\
         writes = {{ name = \"{writes}\", format = \"rgba32f\" }}\n"
    )
}

fn post_pass(extra: &str) -> String {
    format!(
        "[[kind.passes]]\nname = \"post\"\nwgsl = \"post.wgsl\"\nreads = [\"made\"]\n{extra}\n\
         writes = {{ name = \"out\", format = \"rgba32f\" }}\n"
    )
}

fn deciding(mut def: ToolDef) -> ToolDef {
    (def.callbacks).set_runs(Arc::new(|_, params, _, _| {
        Ok(amount(params, "spread") > 0.0)
    }));
    def
}

const ASKS: &str = "when = { hook = true }";

#[test]
fn the_runs_hook_and_a_pass_that_asks_it_need_each_other() {
    let asks_no_one = copying(&[copy_pass("made", ASKS), post_pass("")].concat()).unwrap();
    let e = refusal(asks_no_one);
    assert!(
        e.contains("pass `made` takes its `when` from the hook, so tool.luau needs `runs`"),
        "{e}"
    );
    let never_asked = deciding(copying(&copy_pass("out", "")).unwrap());
    let e = refusal(never_asked);
    assert!(
        e.contains("`runs` in tool.luau needs a pass with `when = { hook = true }` in tool.toml"),
        "{e}"
    );
    let files = [(
        "pixel.wgsl",
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }",
    )];
    let manifest = format!("[kind]\ntype = \"pixel\"\nwgsl = \"pixel.wgsl\"\n{AMOUNTS}");
    let e = refusal(deciding(package("test.pixel", &manifest, &files).unwrap()));
    assert!(
        e.contains("`runs` in tool.luau is for filter and demosaic passes; this kind has none"),
        "{e}"
    );
}

#[test]
fn when_is_either_a_list_or_the_hook() {
    let e = copying(&copy_pass("out", "when = { hook = false }")).unwrap_err();
    assert!(
        e.contains("pass `out`: `when = { hook = false }` says nothing"),
        "{e}"
    );
    for mixed in [
        "when = [\"spread\", { hook = true }]",
        "when = { hook = true, any = [\"spread\"] }",
        "when = true",
    ] {
        let e = copying(&copy_pass("out", mixed)).unwrap_err();
        assert!(
            e.contains("`when` is a list of param paths or `{ hook = true }`"),
            "{mixed}: {e}"
        );
    }
}

#[test]
fn a_hook_that_skips_every_pass_that_makes_the_output_fails_only_for_the_params_it_does_so() {
    let source = {
        let [r, g, b] = source_px(0, 0);
        [r, g, b, 1.0]
    };
    let skipping = [
        vec![copy_pass("out", ASKS)],
        vec![
            copy_pass("made", ASKS),
            post_pass("when = [\"gain\"]\nfallback = \"made\""),
        ],
    ];
    for (nth, passes) in skipping.iter().enumerate() {
        let def = deciding(copying(&passes.concat()).unwrap());
        let mut editing = Editing::with_each(&format!("decided-output-{nth}"), &[def]);
        let (left_out, _) = editing.dragging(0);
        assert_same_pixels(&left_out[..1], &[source], "left out");
        let reason = failure_on_the_row(&editing).expect("the failure is on the tool's row");
        assert!(
            reason.contains("hook `runs` failed: skipped every pass that makes `out`"),
            "{reason}"
        );
        editing.set(0, "spread", 0.5f32);
        assert_same_pixels(&editing.dragging(0).0[..1], &[source], "made");
        assert_eq!(failure_on_the_row(&editing), None);
    }

    let whole = [
        copy_pass("made", ASKS),
        post_pass("when = { hook = true }\nfallback = \"input\""),
    ];
    let def = deciding(copying(&whole.concat()).unwrap());
    let editing = Editing::with_each("decided-output-whole", &[def]);
    assert_same_pixels(&editing.exported().0[..1], &[source], "the fallback");
    assert_eq!(failure_on_the_row(&editing), None);
}

#[test]
fn a_list_of_params_still_needs_a_fallback_for_a_reader_that_always_runs() {
    let passes = [copy_pass("made", "when = [\"spread\"]"), post_pass("")].concat();
    let e = refusal(copying(&passes).unwrap());
    assert!(e.contains("may skip without a fallback"), "{e}");
}

#[test]
fn the_pixel_shader_stands_in_when_the_hook_skips_every_pass_it_does_not_cover() {
    let shortcut = "pixel = { wgsl = \"pixel.wgsl\", covers = [\"post\"] }\n";
    let passes = [copy_pass("made", ASKS), post_pass("")].concat();
    let def = deciding(copying(&format!("{shortcut}{passes}")).unwrap());
    let ctx = Ctx::new(1.0, Size::new(8, 8), Rect::default());
    let takes_it = |params: &Params| {
        let planned = def.plan_passes(Caller::Plan, params, &ctx).unwrap();
        def.uses_pixel_fast_path(&planned)
    };
    assert!(takes_it(&def.default_params()));
    assert!(!takes_it(&def.default_params().with("spread", 0.5f32)));

    let mut editing = Editing::with_each("decided-shortcut", &[def]);
    editing.set(0, "gain", 0.5f32);
    let (shortcut, stats) = editing.exported();
    assert_eq!(stats.pixel_units, 1);
    assert!(shortcut.iter().all(|px| *px == [0.0; 4]));
    editing.set(0, "spread", 0.5f32);
    let (passes, stats) = editing.exported();
    assert_eq!(stats.pixel_units, 0);
    let [r, g, b] = source_px(0, 0);
    assert_same_pixels(&passes[..1], &[[r, g, b, 1.0]], "spread");
}

#[test]
fn a_hook_that_ran_out_of_time_fails_like_any_other() {
    let (mut def, _) = spreading_when_spread();
    def.callbacks.set_runs(Arc::new(|_, _, _, _| {
        Err(prism_core::tool::HookError {
            reason: "took too long".into(),
            fault: HookFault::TimedOut,
        })
    }));
    let ctx = Ctx::new(1.0, SIZE, Rect::default());
    let failure = def
        .plan_passes(Caller::Plan, &def.default_params(), &ctx)
        .unwrap_err();
    assert_eq!(failure.hook, prism_core::tool::Hook::Runs);
    assert_eq!(failure.fault, HookFault::TimedOut);
}
