use prism_core::edit::StackEntry;
use prism_core::engine::KeyedEngine;
use prism_core::params::ParamValue;
use prism_core::registry::{DeviceLimits, Registry};
use prism_core::render::{Render, Working};
use prism_core::testing::{Photo, add_photo, rgb_source};
use prism_core::tool::ToolDef;
use prism_core::{Engine, InstanceId, Place, RenderRequest, RenderScale, Size};

const SIZE: Size = Size::new(96, 64);
const PASSES_THAT_IGNORE_THE_AMOUNT: u32 = 1;

fn two_stage_filter() -> ToolDef {
    let toml = prism_core::package::in_this_package_format(
        "id = \"test.two_stage\"\nversion = 1\nname = \"Two stage\"\nicon = \"icon.svg\"\n\n\
         [kind]\ntype = \"filter\"\noutput = \"out\"\n\n\
         [[kind.passes]]\nname = \"analysis\"\nwgsl = \"analysis.wgsl\"\n\
         writes = { name = \"half\", format = \"rgba32f\" }\n\n\
         [[kind.passes]]\nname = \"apply\"\nwgsl = \"apply.wgsl\"\nreads = [\"half\"]\n\
         writes = { name = \"out\", format = \"rgba32f\" }\n\n\
         [[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
         kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"strength\" } }\n",
    );
    let analysis = "fn run(ctx: PassCtx, p: Params) -> vec4f { \
                    return textureLoad(core_input, ctx.px, 0) * 0.5; }";
    let apply = "fn run(ctx: PassCtx, p: Params, half: texture_2d<f32>) -> vec4f { \
                 let h = textureLoad(half, ctx.px, 0); \
                 return vec4f(h.rgb * (2.0 + p.amount), h.a * 2.0); }";
    let files: Vec<(&str, &str)> = vec![
        ("tool.toml", &toml),
        ("icon.svg", "<svg/>"),
        ("analysis.wgsl", analysis),
        ("apply.wgsl", apply),
    ];
    ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, b)| b.as_bytes().to_vec())
    })
    .expect("the two-stage filter packages")
}

fn engine_with(def: &ToolDef) -> Engine {
    let mut reg = Registry::new(DeviceLimits::DESKTOP);
    reg.add_tool(def.clone())
        .expect("the two-stage filter registers");
    KeyedEngine::new(
        prism_core::testing::gpu_whose_driver_never_swaps_a_running_shader(),
        reg,
    )
    .engine
}

fn photo_with_the_filter(eng: &Engine, def: &ToolDef, name: &str) -> (Photo, InstanceId) {
    let mut photo = add_photo(
        eng,
        rgb_source(name, SIZE, |x, y| [x as f32 / 96.0, y as f32 / 64.0, 0.25]),
    );
    let inst = photo.rec.instance(def);
    let id = inst.id();
    photo.rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Tool(inst))
    });
    (photo, id)
}

fn set_amount(eng: &Engine, photo: &mut Photo, id: InstanceId, amount: f32) {
    photo.rec.edit(eng.registry(), |rec| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", ParamValue::Float(amount))
    });
}

fn live(eng: &Engine, photo: &Photo, id: InstanceId) -> (Vec<[f32; 4]>, u32) {
    let render = Render::live_preview(RenderRequest::full(RenderScale::SOURCE), id, &|| false);
    let (pixels, stats) = eng.render(&photo.rec, &render, Working).unwrap();
    (pixels.data, stats.dispatches)
}

fn exported(eng: &Engine, photo: &Photo) -> Vec<[f32; 4]> {
    let render = Render::export(RenderRequest::full(RenderScale::SOURCE));
    eng.render(&photo.rec, &render, Working).unwrap().0.data
}

fn previewed(eng: &Engine, photo: &Photo) -> u32 {
    let render = Render::preview(RenderRequest::full(RenderScale::SOURCE), &|| false);
    eng.render(&photo.rec, &render, Working)
        .unwrap()
        .1
        .dispatches
}

#[test]
fn dragging_a_param_reruns_only_the_passes_that_read_the_params() {
    let def = two_stage_filter();
    let eng = engine_with(&def);
    let (mut photo, id) = photo_with_the_filter(&eng, &def, "pass-outputs-drag");
    set_amount(&eng, &mut photo, id, 0.25);
    live(&eng, &photo, id);
    set_amount(&eng, &mut photo, id, 0.5);
    let every_pass = previewed(&eng, &photo);
    set_amount(&eng, &mut photo, id, 0.75);
    let (dragged, kept_analysis) = live(&eng, &photo, id);
    assert_eq!(
        every_pass - kept_analysis,
        PASSES_THAT_IGNORE_THE_AMOUNT,
        "the analysis pass, which ignores the amount, is kept from the first frame of the drag"
    );
    assert_eq!(
        dragged,
        exported(&eng, &photo),
        "a kept analysis gives the pixels a full render gives"
    );
}

#[test]
fn a_kept_analysis_is_not_read_for_another_photo() {
    let def = two_stage_filter();
    let eng = engine_with(&def);
    let (mut first, first_id) = photo_with_the_filter(&eng, &def, "pass-outputs-first");
    set_amount(&eng, &mut first, first_id, 0.5);
    live(&eng, &first, first_id);
    let mut second = add_photo(
        &eng,
        rgb_source("pass-outputs-second", SIZE, |x, _| {
            [0.9, x as f32 / 96.0, 0.1]
        }),
    );
    let inst = second.rec.instance(&def);
    let second_id = inst.id();
    second.rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut second, second_id, 0.5);
    let (dragged, _) = live(&eng, &second, second_id);
    assert_eq!(dragged, exported(&eng, &second));
}
