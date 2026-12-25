use super::*;
use crate::edit::{
    Combine, EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, Place, StackEntry,
};
use crate::geom::{Pt, Rect};
use crate::params::{BlobRef, ParamPath, ParamValue, Params, Stroke, StrokePoint};
use crate::plan::Layout;
use crate::render::{Display, NEVER_STALE, Render, Stage, Working, WorkingAt};
use crate::testing::Photo;
use crate::tool::{Length, ToolDef};

const PHOTO: Size = Size::new(64, 48);

const FLOATS: &str = r#"
[[params]]
key = "size"
label = "Size"
kind = { float = { default = 1.0, min = 0.0, max = 32.0, unit = "source_pixels" } }

[[params]]
key = "strength"
label = "Strength"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }
"#;

fn tool(id: &str, head: &str, kind_and_params: &str, wgsl: &str) -> ToolDef {
    tool_of_files(id, head, kind_and_params, &[("main.wgsl", wgsl)])
}

fn tool_of_files(id: &str, head: &str, kind_and_params: &str, shaders: &[(&str, &str)]) -> ToolDef {
    let manifest = crate::package::in_this_package_format(&format!(
        "id = \"{id}\"\nversion = 1\nname = \"{id}\"\nicon = \"icon.svg\"\n{head}\n{kind_and_params}"
    ));
    ToolDef::from_files(&|name| match name {
        "tool.toml" => Some(manifest.as_bytes().to_vec()),
        "icon.svg" => Some(b"<svg/>".to_vec()),
        shader => (shaders.iter())
            .find(|(file, _)| *file == shader)
            .map(|(_, wgsl)| wgsl.as_bytes().to_vec()),
    })
    .expect("a tool this test wrote")
}

fn filter(id: &str, head: &str, pass: &str, wgsl: &str) -> ToolDef {
    let kind = format!(
        "[kind]\ntype = \"filter\"\noutput = \"out\"\n[[kind.passes]]\nname = \"p\"\nwgsl = \"main.wgsl\"\n{pass}\n{FLOATS}"
    );
    tool(id, head, &kind, wgsl)
}

fn float(params: &Params, key: &str) -> f32 {
    (params.at_as(&ParamPath::key(key))).expect("a float this test declared")
}

fn image_filter(id: &str, pass: &str) -> ToolDef {
    filter(
        id,
        "",
        &format!("writes = {{ name = \"out\", format = \"rgba32f\" }}\n{pass}"),
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return textureLoad(core_input, ctx.px, 0); }",
    )
}

fn reaching_by_hook(mut def: ToolDef) -> ToolDef {
    def.callbacks.set_reach(Arc::new(|_, params, _, _| {
        Ok(Length::SourcePx(float(params, "size")))
    }));
    def
}

fn widening_mask_modifier() -> ToolDef {
    reaching_by_hook(filter(
        "test.widen",
        "input = \"mask\"\noutput = \"mask\"",
        "reads = [\"mask\"]\nreach = { hook = true }\nwrites = { name = \"out\", format = \"r32f\" }",
        "fn run(ctx: PassCtx, p: Params, mask: texture_2d<f32>) -> f32 { return textureLoad(mask, ctx.px, 0).r; }",
    ))
}

fn frame_shortening_geometry() -> ToolDef {
    let mut def = tool(
        "test.shorten",
        "",
        &format!(
            "[kind]\ntype = \"geometry\"\nwgsl = \"main.wgsl\"\nframe = \"changes\"\n{FLOATS}"
        ),
        "fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f { return out_pos; }",
    );
    (def.callbacks).set_inverse(Arc::new(|_, _, _| Ok(Arc::new(|_, at| Ok(at.to_vec())))));
    (def.callbacks).set_bounds(Arc::new(|_, params, _, frame: Rect| {
        let height = frame.height() * (1.0 - 0.5 * float(params, "strength"));
        Ok(Rect::new(
            frame.min,
            Pt::new(frame.max.x, frame.min.y + height),
        ))
    }));
    def
}

fn brush() -> ToolDef {
    tool(
        "test.brush",
        "output = \"mask\"",
        r#"[kind]
type = "brush"
wgsl = "main.wgsl"
strokes = "strokes"
image_when = ["follow"]

[[params]]
key = "strokes"
label = "Strokes"
kind = "strokes"

[[params]]
key = "follow"
label = "Follow"
kind = { bool = { default = false } }
"#,
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { \
         var c = core_dab_base(); \
         for (var i = 0u; i < p.strokes.count; i++) { \
         let dab = core_dab(p.strokes, i); \
         if (distance(ctx.pos, dab.pos) < dab.radius) { c = max(c, dab.flow); } } \
         if (p.follow != 0u) { c *= textureLoad(core_input, ctx.px, 0).r; } \
         return c; }",
    )
}

fn demosaic_showing(light: &str) -> ToolDef {
    tool(
        "test.demosaic",
        "input = \"mosaic\"",
        "[kind]\ntype = \"demosaic\"\npatterns = [[2, 2]]\noutput = \"out\"\n[[kind.passes]]\nname = \"p\"\nwgsl = \"main.wgsl\"\nwrites = { name = \"out\", format = \"rgba32f\" }",
        &format!(
            "fn run(ctx: PassCtx, p: Params) -> vec4f {{ return vec4f(vec3f({light}), 1.0); }}"
        ),
    )
}

const LIGHT_OF_THE_PHOTOSITE: &str = "textureLoad(core_input, ctx.px, 0).r";

fn stroke(row: usize, radius: f32) -> Stroke {
    let y = 0.1 + 0.1 * (row % 6) as f32;
    let points = [0.1, 0.9].map(|x| StrokePoint {
        at: Pt::new(x, y),
        pressure: 1.0,
    });
    Stroke {
        points: points.to_vec(),
        radius,
        hardness: 0.5,
        flow: 0.5 + 0.01 * row as f32,
        erase: false,
    }
}

struct Edited {
    eng: Engine,
    rec: Photo,
}

impl Edited {
    fn with_tools(defs: &[ToolDef]) -> Self {
        Self::of_a_photo(PHOTO, defs)
    }

    fn of_a_photo(size: Size, defs: &[ToolDef]) -> Self {
        let source = crate::testing::flat_source("kept-between-edits", size, [0.2; 3]);
        Self::of(source, defs)
    }

    fn of(source: SourceImage, defs: &[ToolDef]) -> Self {
        let mut registry = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        for def in defs {
            registry.add_tool(def.clone()).unwrap();
        }
        let eng = KeyedEngine::new(
            crate::testing::gpu_whose_driver_never_swaps_a_running_shader(),
            registry,
        )
        .engine;
        let rec = crate::testing::add_photo(&eng, source);
        Self { eng, rec }
    }

    fn push(&mut self, entry: StackEntry) {
        (self.rec).edit(self.eng.registry(), |rec| rec.push(Place::Stack, entry));
    }

    fn set(&mut self, id: InstanceId, write: impl FnOnce(&mut Params)) {
        self.rec.edit(self.eng.registry(), |rec| {
            let inst = rec.find_mut(id).unwrap();
            write(&mut inst.params_checked_on_drop(self.eng.registry()))
        });
    }

    fn under_a_mask(&mut self, source: Instance, modifiers: Vec<Instance>, inside: &ToolDef) {
        let mask = Mask {
            layers: vec![MaskLayer {
                source,
                combine: Combine::Add,
                density: 1.0,
                invert: false,
            }],
            modifiers,
            invert: false,
        };
        let inside = StackEntry::Tool(self.rec.instance(inside));
        let stack: MaskStack = self.rec.mask_stack("", mask).with_entries(vec![inside]);
        self.push(StackEntry::Masked(stack));
    }

    fn push_raw(&mut self, inst: Instance) {
        let mut developed = self.rec.raw().cloned().expect("a mosaic is developed");
        developed.tools.push(inst);
        (self.rec).edit(self.eng.registry(), |rec| rec.set_raw(Some(developed)));
    }

    fn shown_at(&self, scale: RenderScale) -> Vec<[f32; 4]> {
        let preview = Render::preview(RenderRequest::full(scale), NEVER_STALE);
        (self.eng.render(&self.rec, &preview, Working).unwrap().0).data
    }

    fn layout(&self) -> Arc<Layout> {
        let src = self.eng.source(&self.rec).unwrap();
        let ctx = RenderCtx::new(&self.eng, crate::lock::TurnClass::Interactive, None);
        let res = self.eng.resolve(&self.rec);
        ctx.layout(Caller::Plan, &res, &src, ReadScale::SOURCE)
            .unwrap()
    }

    fn keeps_its_layout_when(&mut self, id: InstanceId, write: impl FnOnce(&mut Params)) -> bool {
        let before = self.layout();
        self.set(id, write);
        let after = self.layout();
        Arc::ptr_eq(&before, &after)
    }
}

fn one_tool(def: ToolDef) -> (Edited, InstanceId) {
    let mut edited = Edited::with_tools(std::slice::from_ref(&def));
    let inst = edited.rec.instance(&def);
    let id = inst.id();
    edited.push(StackEntry::Tool(inst));
    (edited, id)
}

fn set_to(key: &'static str, value: f32) -> impl FnOnce(&mut Params) {
    move |params| params.set(key, value)
}

#[test]
fn a_geometry_edit_makes_a_new_layout() {
    let (mut edited, id) = one_tool(frame_shortening_geometry());
    let before = edited.layout().final_frame;
    assert!(!edited.keeps_its_layout_when(id, set_to("strength", 0.5)));
    assert_ne!(edited.layout().final_frame, before);
}

#[test]
fn turning_a_pass_on_makes_a_new_layout_and_changing_its_strength_does_not() {
    let pass = "reach = { render_px = 4 }\nwhen = [\"strength\"]\nfallback = \"input\"";
    let (mut edited, id) = one_tool(image_filter("test.when", pass));
    assert!(!edited.keeps_its_layout_when(id, set_to("strength", 0.5)));
    assert!(edited.keeps_its_layout_when(id, set_to("strength", 0.7)));
    assert!(!edited.keeps_its_layout_when(id, set_to("strength", 0.0)));
}

#[test]
fn an_edit_a_runs_hook_may_read_makes_a_new_layout() {
    let pass = "when = { hook = true }\nfallback = \"input\"";
    let mut def = image_filter("test.runs", pass);
    def.callbacks.set_runs(Arc::new(|_, params, _, _| {
        Ok(float(params, "strength") > 0.5)
    }));
    let (mut edited, id) = one_tool(def);
    let runs = |edited: &Edited| {
        let at = crate::plan::PlannedAt::LayoutScale;
        edited.layout().planned().passes(id, at).runs(0)
    };
    assert!(!runs(&edited));
    assert!(!edited.keeps_its_layout_when(id, set_to("strength", 0.75)));
    assert!(runs(&edited));
    assert!(!edited.keeps_its_layout_when(id, set_to("strength", 0.25)));
    assert!(!runs(&edited));
}

#[test]
fn an_edit_of_what_a_filters_reach_reads_makes_a_new_layout() {
    let by_terms = "reach = { param = \"size\", times = 2.0, render_px = 1 }";
    let (mut edited, id) = one_tool(image_filter("test.terms", by_terms));
    assert!(!edited.keeps_its_layout_when(id, set_to("size", 5.0)));
    assert!(edited.keeps_its_layout_when(id, set_to("strength", 0.5)));

    let by_hook = "reach = { hook = true }";
    let (mut edited, id) = one_tool(reaching_by_hook(image_filter("test.hook", by_hook)));
    assert!(!edited.keeps_its_layout_when(id, set_to("size", 5.0)));
}

#[test]
fn only_a_brush_that_reads_the_image_makes_a_new_layout_and_only_for_a_wider_stroke() {
    let (brush, inside) = (brush(), image_filter("test.inside", ""));
    let mut edited = Edited::with_tools(&[brush.clone(), inside.clone()]);
    let source = edited.rec.instance(&brush);
    let id = source.id();
    edited.under_a_mask(source, vec![], &inside);
    let painted = |radii: &[f32]| {
        let strokes: Vec<Stroke> = (radii.iter().enumerate())
            .map(|(row, &radius)| stroke(row, radius))
            .collect();
        move |params: &mut Params| params.set("strokes", strokes)
    };
    assert!(edited.keeps_its_layout_when(id, painted(&[0.05])));
    assert!(edited.keeps_its_layout_when(id, painted(&[0.05, 0.2])));
    assert!(!edited.keeps_its_layout_when(id, |params| params.set("follow", true)));
    assert!(edited.keeps_its_layout_when(id, painted(&[0.05, 0.2, 0.1])));
    assert!(!edited.keeps_its_layout_when(id, painted(&[0.05, 0.2, 0.3])));
}

#[test]
fn an_edit_of_a_mask_modifiers_reach_makes_a_new_layout() {
    let tools = [
        brush(),
        widening_mask_modifier(),
        image_filter("test.inside", ""),
    ];
    let mut edited = Edited::with_tools(&tools);
    let [brush, widen, inside] = &tools;
    let (source, modifier) = (edited.rec.instance(brush), edited.rec.instance(widen));
    let id = modifier.id();
    edited.under_a_mask(source, vec![modifier], inside);
    assert!(!edited.keeps_its_layout_when(id, set_to("size", 9.0)));
}

fn range_mask() -> ToolDef {
    tool(
        "test.range",
        "output = \"mask\"",
        &format!("[kind]\ntype = \"range_mask\"\nwgsl = \"main.wgsl\"\n{FLOATS}"),
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return px.r; }",
    )
}

struct DragBelowARangeMask {
    edited: Edited,
    before: InstanceId,
    dragged: InstanceId,
}

impl DragBelowARangeMask {
    fn of(before: ToolDef, dragged: ToolDef) -> Self {
        let tools = [
            before,
            dragged,
            range_mask(),
            image_filter("test.inside", ""),
        ];
        let mut edited = Edited::with_tools(&tools);
        let [before, dragged, range, inside] = &tools;
        let [before, dragged, range] = [before, dragged, range].map(|def| edited.rec.instance(def));
        let (before_id, dragged_id) = (before.id(), dragged.id());
        edited.push(StackEntry::Tool(before));
        edited.push(StackEntry::Tool(dragged));
        edited.under_a_mask(range, vec![], inside);
        Self {
            edited,
            before: before_id,
            dragged: dragged_id,
        }
    }

    fn analysis_kept_after_setting(
        &mut self,
        id: InstanceId,
        key: &'static str,
        value: f32,
    ) -> Option<Img> {
        let Self {
            edited, dragged, ..
        } = self;
        edited.set(id, set_to(key, value));
        let view = RenderRequest::full(RenderScale::SOURCE);
        let render = Render::live_preview(view, *dragged, NEVER_STALE);
        edited.eng.render(&edited.rec, &render, Display).unwrap();
        let mut kept = edited.eng.caches.analyses_kept_by_the_drag();
        assert!(kept.len() <= 1, "this photo is one tile");
        Some(kept.pop()?.result.img)
    }

    fn analysis_kept_after_dragging(&mut self, key: &'static str, to: f32) -> Option<Img> {
        self.analysis_kept_after_setting(self.dragged, key, to)
    }
}

fn reaching_one_px(id: &str) -> ToolDef {
    image_filter(id, "reach = { render_px = 1 }")
}

#[test]
fn a_drag_below_a_range_mask_analyses_the_tools_before_the_dragged_one_once() {
    let before = reaching_one_px("test.before");
    let mut drag = DragBelowARangeMask::of(before, image_filter("test.dragged", ""));
    let first = drag.analysis_kept_after_dragging("strength", 0.1).unwrap();
    let second = drag.analysis_kept_after_dragging("strength", 0.2).unwrap();
    assert!(second.same_texture(&first));
    let edited = (drag.analysis_kept_after_setting(drag.before, "strength", 0.3)).unwrap();
    assert!(!edited.same_texture(&first), "another tool changed");
    let after_it = drag.analysis_kept_after_dragging("strength", 0.4).unwrap();
    assert!(after_it.same_texture(&edited));
}

#[test]
fn a_drag_that_makes_a_new_layout_each_frame_reuses_the_analysis_the_layout_leaves_alone() {
    let dragged = reaching_by_hook(image_filter("test.dragged", "reach = { hook = true }"));
    let mut drag = DragBelowARangeMask::of(reaching_one_px("test.before"), dragged);
    let first = drag.analysis_kept_after_dragging("size", 5.0).unwrap();
    let layout = drag.edited.layout();
    let second = drag.analysis_kept_after_dragging("size", 9.0).unwrap();
    assert!(!Arc::ptr_eq(&layout, &drag.edited.layout()));
    assert!(second.same_texture(&first));
}

#[test]
fn a_dragged_crop_reuses_the_analysis_of_the_frame_it_crops() {
    let before = reaching_one_px("test.before");
    let mut drag = DragBelowARangeMask::of(before, frame_shortening_geometry());
    let [first, second, third] = [0.1, 0.5, 0.9]
        .map(|strength| (drag.analysis_kept_after_dragging("strength", strength)).unwrap());
    assert!(second.same_texture(&first) && third.same_texture(&first));
}

#[test]
fn a_drag_keeps_no_analysis_of_pixel_tools_as_they_run_again_in_one_dispatch() {
    let mut drag = DragBelowARangeMask::of(halving(), image_filter("test.dragged", ""));
    let kept = drag.analysis_kept_after_dragging("strength", 0.1);
    assert!(kept.is_none());
}

fn halving() -> ToolDef {
    tool(
        "test.halve",
        "",
        "[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"",
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px * 0.5; }",
    )
}

struct Painting {
    edited: Edited,
    brush: InstanceId,
    strokes: Vec<Stroke>,
}

impl Painting {
    fn of(strokes: usize) -> Self {
        let (def, inside) = (brush(), image_filter("test.inside", ""));
        let mut edited = Edited::with_tools(&[def.clone(), inside.clone()]);
        let source = edited.rec.instance(&def);
        let brush = source.id();
        edited.under_a_mask(source, vec![], &inside);
        Self {
            edited,
            brush,
            strokes: (0..strokes).map(|row| stroke(row, 0.02)).collect(),
        }
    }

    fn render(&mut self, live: Option<InstanceId>) {
        let strokes = self.strokes.clone();
        (self.edited).set(self.brush, |params| params.set("strokes", strokes));
        let view = RenderRequest::full(RenderScale::SOURCE);
        let render = match live {
            Some(id) => Render::live_preview(view, id, NEVER_STALE),
            None => Render::preview(view, NEVER_STALE),
        };
        let rec: &EditRecord = &self.edited.rec;
        self.edited.eng.render(rec, &render, Display).unwrap();
    }

    fn strokes_laid_by_a_frame(&mut self, live: Option<InstanceId>) -> usize {
        let before = crate::wgsl::strokes_laid_by_this_thread();
        self.render(live);
        crate::wgsl::strokes_laid_by_this_thread() - before
    }

    fn strokes_laid_by_each_frame_of_a_drag_that_paints_one_more(&mut self) -> Vec<usize> {
        const FRAMES: usize = 4;
        (0..FRAMES)
            .map(|_| {
                self.strokes.push(stroke(self.strokes.len(), 0.02));
                self.strokes_laid_by_a_frame(Some(self.brush))
            })
            .collect()
    }

    fn outgrows_the_cache_of_uniforms(&self) -> bool {
        let caches = &self.edited.eng.caches;
        let strokes = self.strokes.iter();
        let dab_bytes = std::mem::size_of_val(crate::wgsl::stroke_dabs(strokes).as_slice());
        dab_bytes as u64 > caches.share(crate::cache::Store::Uniforms)
    }
}

const STROKES_ALREADY_PAINTED: usize = 6;

#[test]
fn a_frame_of_a_drag_lays_only_the_dabs_of_the_stroke_it_adds() {
    let mut painting = Painting::of(STROKES_ALREADY_PAINTED);
    let first = painting.strokes_laid_by_a_frame(Some(painting.brush));
    assert_eq!(first, STROKES_ALREADY_PAINTED);
    assert!(!painting.outgrows_the_cache_of_uniforms());
    let laid = painting.strokes_laid_by_each_frame_of_a_drag_that_paints_one_more();
    assert_eq!(laid, [1, 1, 1, 1]);
}

#[test]
fn a_painting_too_large_for_the_cache_keeps_its_dabs_until_the_drag_ends() {
    const TOTAL_WITH_LITTLE_ROOM_FOR_UNIFORMS: u64 = 2 << 20;
    let mut painting = Painting::of(STROKES_ALREADY_PAINTED);
    (painting.edited.eng).set_cache_budget(TOTAL_WITH_LITTLE_ROOM_FOR_UNIFORMS);
    assert!(painting.outgrows_the_cache_of_uniforms());
    painting.render(Some(painting.brush));
    let laid = painting.strokes_laid_by_each_frame_of_a_drag_that_paints_one_more();
    assert_eq!(laid, [1, 1, 1, 1]);

    let kept = Arc::downgrade(
        &painting
            .edited
            .eng
            .caches
            .newest_uniform_resources()
            .unwrap(),
    );
    painting.edited.eng.caches.follow_the_drag(None);
    assert!(kept.upgrade().is_none(), "freed when the drag ends");
}

#[test]
fn a_background_render_between_the_frames_of_a_drag_leaves_the_dabs_the_drag_keeps() {
    const TOTAL_WITH_LITTLE_ROOM_FOR_UNIFORMS: u64 = 2 << 20;
    let mut painting = Painting::of(STROKES_ALREADY_PAINTED);
    (painting.edited.eng).set_cache_budget(TOTAL_WITH_LITTLE_ROOM_FOR_UNIFORMS);
    painting.render(Some(painting.brush));
    let another_photo = crate::testing::rgb_source("another", PHOTO, |x, y| {
        [x as f32 / 64.0, y as f32 / 48.0, 0.5]
    });
    let (_open, another) = painting.edited.eng.add_source(another_photo).unwrap();
    let view = RenderRequest::full(RenderScale::SOURCE);
    let in_the_background = Render::final_render(view);
    (painting.edited.eng)
        .render(&another, &in_the_background, Display)
        .unwrap();
    let laid = painting.strokes_laid_by_each_frame_of_a_drag_that_paints_one_more();
    assert_eq!(laid, [1, 1, 1, 1]);
}

#[test]
fn a_preview_keeps_of_a_filters_result_only_what_the_tools_after_it_read() {
    const LARGE_PHOTO: Size = Size::new(256, 192);
    const ZOOMED_IN_ON: Region = Region::new(96, 64, 32, 32);
    const REACH: u32 = 48;
    let bytes_of = |size: Size| {
        let texel = crate::wgsl::WORKING.block_copy_size(None);
        size.w as u64 * size.h as u64 * texel.expect("an uncompressed format") as u64
    };
    let wide = image_filter("test.wide", &format!("reach = {{ render_px = {REACH} }}"));
    let after_it = halving();
    let mut edited = Edited::of_a_photo(LARGE_PHOTO, &[wide.clone(), after_it.clone()]);
    let tools = [&wide, &after_it].map(|def| edited.rec.instance(def));
    let dragged = tools[1].id();
    for tool in tools {
        edited.push(StackEntry::Tool(tool));
    }
    let view = RenderRequest::full(RenderScale::SOURCE).region(ZOOMED_IN_ON);
    let render = Render::live_preview(view, dragged, NEVER_STALE);
    edited.eng.render(&edited.rec, &render, Display).unwrap();
    let kept = edited.eng.caches.bytes(crate::cache::Store::Frames);
    let shown = ZOOMED_IN_ON.size();
    let developed = Size::new(shown.w + 2 * REACH, shown.h + 2 * REACH);
    assert_eq!(kept, bytes_of(developed) + bytes_of(shown));
}

#[test]
fn a_preview_that_stops_before_a_tool_drops_no_halo_for_the_tools_it_leaves_out() {
    let wide = image_filter("test.wide", "reach = { render_px = 16 }");
    let left_out = halving();
    let mut edited = Edited::with_tools(&[wide.clone(), left_out.clone()]);
    let [wide, left_out] = [&wide, &left_out].map(|def| edited.rec.instance(def));
    let left_out_id = left_out.id();
    edited.push(StackEntry::Tool(wide));
    edited.push(StackEntry::Tool(left_out));
    let view = RenderRequest::full(RenderScale::SOURCE).region(Region::new(24, 16, 16, 16));
    let preview = Render::preview(view, NEVER_STALE);
    let halos_dropped = || edited.eng.halos_dropped.load(Ordering::Relaxed);
    let stopped = WorkingAt(Stage::Before(left_out_id));
    edited.eng.render(&edited.rec, &preview, stopped).unwrap();
    assert_eq!(halos_dropped(), 0);
    edited.eng.render(&edited.rec, &preview, Working).unwrap();
    assert_eq!(halos_dropped(), 1);
}

#[test]
fn a_texture_the_caches_let_go_is_bound_by_no_parked_recording() {
    let wide = image_filter("test.wide", "reach = { render_px = 16 }");
    let mut edited = Edited::with_tools(std::slice::from_ref(&wide));
    let tool = edited.rec.instance(&wide);
    edited.push(StackEntry::Tool(tool));
    let binds_a_dead_texture =
        |edited: &Edited| (edited.eng.caches).a_parked_recording_binds_a_dead_texture();
    let show = |edited: &Edited| {
        let view = RenderRequest::full(RenderScale::SOURCE);
        let preview = Render::preview(view, NEVER_STALE);
        edited.eng.render(&edited.rec, &preview, Display).unwrap();
    };
    show(&edited);
    assert!(!binds_a_dead_texture(&edited), "after a render");
    edited.eng.caches.clear();
    assert!(!binds_a_dead_texture(&edited), "after clearing the caches");
    show(&edited);
    let id = edited.rec.source().id.0.clone();
    edited.eng.caches.forget_renders_of_source(&id);
    assert!(!binds_a_dead_texture(&edited), "after the photo is redone");
    show(&edited);
    edited.eng.caches.forget_source(&id);
    assert!(!binds_a_dead_texture(&edited), "after the photo is closed");
}

fn mask_reading(id: &str, wgsl_value: &str, params: &str) -> ToolDef {
    tool(
        id,
        "output = \"mask\"",
        &format!("[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"\n{params}"),
        &format!("fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {{ return {wgsl_value}; }}"),
    )
}

const FLOW_OF_THE_FIRST_DAB: &str = "core_dab(CoreDataRef(0u, 1u, 8u), 0u).flow";
const FLOWS: [f32; 2] = [0.2, 0.9];

fn one_stroke_flowing(flow: f32) -> impl FnOnce(&mut Params) {
    let stroke = Stroke {
        flow,
        ..stroke(0, 0.05)
    };
    |params| params.set("strokes", vec![stroke])
}

fn storing_the_brightness_it_sees(mut def: ToolDef) -> ToolDef {
    def.callbacks.set_frame_probe(FrameProbe {
        needed: None,
        compute: Arc::new(|_, probed| {
            let reds = probed.input.data.iter().map(|px| px[0]);
            let brightness = reds.sum::<f32>() / probed.input.data.len() as f32;
            Recorded::reading_everything(Ok(ProbeValue {
                stat: [brightness, 0.0, 0.0, 0.0],
                data: vec![],
            }))
        }),
    });
    def
}

#[test]
fn a_probe_after_a_tool_that_reads_what_another_tool_stores_follows_edits_of_that_tool() {
    let peeking = mask_reading("test.peeking", FLOW_OF_THE_FIRST_DAB, "");
    let probing = storing_the_brightness_it_sees(image_filter("test.probing", ""));
    let (brush, inside) = (brush(), halving());
    let tools = [&peeking, &probing, &brush, &inside].map(ToolDef::clone);
    let mut edited = Edited::with_tools(&tools);
    let [peeking, probing, painted] =
        [&peeking, &probing, &brush].map(|def| edited.rec.instance(def));
    let (probing_id, brush_id) = (probing.id(), painted.id());
    edited.under_a_mask(peeking, vec![], &inside);
    edited.push(StackEntry::Tool(probing));
    edited.under_a_mask(painted, vec![], &inside);
    let half = RenderRequest::full(RenderScale::new(0.5));
    let [first, second] = FLOWS.map(|flow| {
        edited.set(brush_id, one_stroke_flowing(flow));
        let live = Render::live_preview(half, brush_id, NEVER_STALE);
        edited.eng.render(&edited.rec, &live, Working).unwrap();
        let probed = edited.eng.frame_probe_value(&edited.rec, probing_id);
        probed.unwrap().expect("the render probed").stat[0]
    });
    assert!(first > second, "{first} then {second}");
}

#[test]
fn a_demosaic_that_reads_what_another_tool_stores_follows_edits_of_that_tool() {
    let peeking = demosaic_showing(FLOW_OF_THE_FIRST_DAB);
    let (brush, inside) = (brush(), halving());
    let raw = crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.2);
    let mut edited = Edited::of(raw, &[peeking, brush.clone(), inside.clone()]);
    let painted = edited.rec.instance(&brush);
    let brush_id = painted.id();
    edited.under_a_mask(painted, vec![], &inside);
    for scale in [RenderScale::SOURCE, RenderScale::new(0.5)] {
        let [first, second] = FLOWS.map(|flow| {
            edited.set(brush_id, one_stroke_flowing(flow));
            let live = Render::live_preview(RenderRequest::full(scale), brush_id, NEVER_STALE);
            let shown = edited.eng.render(&edited.rec, &live, Working).unwrap().0;
            shown.data[0][0]
        });
        assert!(first < second, "{first} then {second} at {scale:?}");
    }
}

#[test]
fn a_dragged_demosaic_after_a_raw_tool_that_reads_what_another_tool_stores_follows_edits_of_it() {
    const COPY_THEN_SCALE: &str = r#"[kind]
type = "demosaic"
patterns = [[2, 2]]
output = "out"
[[kind.passes]]
name = "copied"
wgsl = "copy.wgsl"
writes = { name = "copied", format = "rgba32f" }
[[kind.passes]]
name = "scaled"
wgsl = "scale.wgsl"
reads = ["copied"]
writes = { name = "out", format = "rgba32f" }"#;
    let scaling = tool_of_files(
        "test.scaling",
        "input = \"mosaic\"",
        &format!("{COPY_THEN_SCALE}\n{FLOATS}"),
        &[
            (
                "copy.wgsl",
                "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(textureLoad(core_input, ctx.px, 0).rrr, 1.0); }",
            ),
            (
                "scale.wgsl",
                "fn run(ctx: PassCtx, p: Params, copied: texture_2d<f32>) -> vec4f { return textureLoad(copied, ctx.px, 0) * (1.0 + p.strength); }",
            ),
        ],
    );
    let peeking = tool(
        "test.peeking",
        "input = \"mosaic\"",
        "[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"",
        &format!(
            "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {{ return vec4f({FLOW_OF_THE_FIRST_DAB}); }}"
        ),
    );
    let (brush, inside) = (brush(), halving());
    let raw = crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.2);
    let tools = [&scaling, &peeking, &brush, &inside].map(ToolDef::clone);
    let mut edited = Edited::of(raw, &tools);
    let [peeking, painted] = [&peeking, &brush].map(|def| edited.rec.instance(def));
    let brush_id = painted.id();
    let mut developed = edited.rec.raw().cloned().expect("a mosaic is developed");
    let demosaic_id = developed.demosaic.id();
    developed.tools = vec![peeking];
    (edited.rec).edit(edited.eng.registry(), |rec| rec.set_raw(Some(developed)));
    edited.under_a_mask(painted, vec![], &inside);
    let [first, second] = FLOWS.map(|flow| {
        edited.set(brush_id, one_stroke_flowing(flow));
        let shown = [0.1, 0.2, 0.3].map(|strength| {
            edited.set(demosaic_id, set_to("strength", strength));
            let whole = RenderRequest::full(RenderScale::SOURCE);
            let live = Render::live_preview(whole, demosaic_id, NEVER_STALE);
            let shown = edited.eng.render(&edited.rec, &live, Working).unwrap().0;
            shown.data[0][0]
        });
        shown[0]
    });
    assert!(first < second, "{first} then {second}");
}

#[test]
fn a_tool_reading_what_another_tool_stores_follows_edits_of_that_tool() {
    let peeking = mask_reading("test.peeking", FLOW_OF_THE_FIRST_DAB, "");
    let (brush, inside) = (brush(), halving());
    let mut edited = Edited::with_tools(&[peeking.clone(), brush.clone(), inside.clone()]);
    let [peeking, painted] = [&peeking, &brush].map(|def| edited.rec.instance(def));
    let brush_id = painted.id();
    edited.under_a_mask(peeking, vec![], &inside);
    edited.under_a_mask(painted, vec![], &inside);
    let mut shown = Vec::new();
    for flow in FLOWS {
        edited.set(brush_id, one_stroke_flowing(flow));
        let view = RenderRequest::full(RenderScale::SOURCE);
        let live = Render::live_preview(view, brush_id, NEVER_STALE);
        let render = || (edited.eng.render(&edited.rec, &live, Working).unwrap().0).data;
        let kept_from_before = render();
        edited.eng.clear_caches();
        assert!(kept_from_before == render(), "flow {flow}");
        shown.push(kept_from_before);
    }
    assert!(shown[0] != shown[1]);
}

#[test]
fn only_a_tool_that_may_reach_data_it_does_not_store_follows_the_edits_of_others() {
    const LEVELS: &str = r#"
[[params]]
key = "levels"
label = "Levels"
kind = { list = { item = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }, default_len = 2, max_len = 2 } }
"#;
    let follows_others = |wgsl_value: &str, params: &str| {
        let def = mask_reading("test.reads", wgsl_value, params);
        let edited = Edited::with_tools(std::slice::from_ref(&def));
        (edited.eng.registry()).may_read_what_other_tools_share(&def.id)
    };
    assert!(!follows_others("px.r", ""));
    assert!(!follows_others("levels_item(p.levels, 0u)", LEVELS));
    assert!(follows_others("core_data[p.levels.offset]", LEVELS));
    let stored = |key: &str, kind: &str| {
        format!("[[params]]\nkey = \"{key}\"\nlabel = \"Stored\"\nkind = {kind}\n")
    };
    let readers = [
        (
            "core_curve(CoreCurve(), 0.5)",
            stored("levels", r#"{ curve = {} }"#),
        ),
        (
            "core_gradient(CoreGradient(), 0.5).r",
            stored("levels", r#"{ gradient = {} }"#),
        ),
        (
            "core_lut3d(CoreLut3d(), px.rgb).r",
            stored("levels", r#""lut3d""#),
        ),
        (
            "core_dab(CoreDataRef(), 0u).flow",
            stored("levels", r#""strokes""#),
        ),
    ];
    for (reads, own) in &readers {
        assert!(follows_others(reads, ""), "{reads}");
        assert!(follows_others(reads, LEVELS), "{reads} beside a list");
        assert!(
            !follows_others(reads, own),
            "{reads} beside a param it reads"
        );
    }
    assert!(follows_others("textureLoad(core_atlas, vec2i(0), 0).r", ""));
    assert!(follows_others("textureLoad(core_luts, vec3i(0), 0).r", ""));
}

const BLOB: &str = "[[params]]\nkey = \"levels\"\nlabel = \"Levels\"\nkind = \"blob\"\n";

fn one_pixel_blob(value: f32) -> Blob {
    Blob {
        width: 1,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![value]),
    }
}

#[test]
fn a_developed_photo_follows_what_the_blob_of_a_raw_tool_holds_now() {
    let levelling = tool(
        "test.levelling",
        "input = \"mosaic\"",
        &format!("[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"\n{BLOB}"),
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return vec4f(blob_levels_sample(ctx.pos, ctx.frame).r); }",
    );
    let raw = crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.2);
    let demosaic = demosaic_showing(LIGHT_OF_THE_PHOTOSITE);
    let mut edited = Edited::of(raw, &[demosaic, levelling.clone()]);
    let inst = edited.rec.instance(&levelling);
    let (id, held) = (inst.id(), BlobRef("named-by-hand".into()));
    edited.push_raw(inst);
    edited.set(id, |params| {
        params.set("levels", ParamValue::Blob(Some(held.clone())))
    });
    let [dark, bright] = [0.1, 0.6].map(|value| {
        edited.rec.edit(edited.eng.registry(), |rec| {
            let blob = (held.clone(), one_pixel_blob(value));
            rec.merge_blobs(&crate::edit::Blobs::from_saved([blob].into()));
        });
        edited.shown_at(RenderScale::new(0.5))
    });
    assert!(dark[0][0] < bright[0][0], "{:?} {:?}", dark[0], bright[0]);
}

#[test]
fn a_render_after_a_hook_ran_out_of_memory_shows_what_a_cold_render_shows() {
    let memory_is_full = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failing_while_memory_is_full = |mut def: ToolDef| {
        let memory_is_full = memory_is_full.clone();
        def.callbacks.set_reach(Arc::new(move |_, _, _, _| {
            match memory_is_full.load(Ordering::SeqCst) {
                false => Ok(Length::RenderPx(1.0)),
                true => Err(crate::tool::HookError {
                    reason: "the script's memory is full".into(),
                    fault: crate::tool::HookFault::OutOfMemory,
                }),
            }
        }));
        def
    };
    let halves = |head: &str, format: &str, texel: &str| {
        let pass = format!(
            "reach = {{ hook = true }}\nwrites = {{ name = \"out\", format = \"{format}\" }}"
        );
        let wgsl = format!(
            "fn run(ctx: PassCtx, p: Params) -> {texel} {{ return 0.5 * textureLoad(core_input, ctx.px, 0){}; }}",
            if texel == "f32" { ".r" } else { "" }
        );
        failing_while_memory_is_full(filter("test.halves", head, &pass, &wgsl))
    };
    let raw = || crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.8);
    let shows_the_probed = filter(
        "test.shows",
        "",
        "writes = { name = \"out\", format = \"rgba32f\" }",
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(core_probe().x); }",
    );
    let shows_the_probed = storing_the_brightness_it_sees(shows_the_probed);
    let kept_up_to_date = |scale: f32, in_the_raw: bool, read_by: &ToolDef| {
        let failing = match in_the_raw {
            true => halves("input = \"mosaic\"", "r32f", "f32"),
            false => halves("", "rgba32f", "vec4f"),
        };
        let inside = halving();
        let demosaic = demosaic_showing(LIGHT_OF_THE_PHOTOSITE);
        let tools = [demosaic, failing.clone(), read_by.clone(), inside.clone()];
        let mut edited = Edited::of(raw(), &tools);
        let [failing, reader] = [&failing, read_by].map(|def| edited.rec.instance(def));
        match in_the_raw {
            true => edited.push_raw(failing),
            false => edited.push(StackEntry::Tool(failing)),
        }
        match read_by.output {
            crate::tool::ToolOutput::Mask => edited.under_a_mask(reader, vec![], &inside),
            _ => edited.push(StackEntry::Tool(reader)),
        }
        memory_is_full.store(true, Ordering::SeqCst);
        let while_it_fails = edited.shown_at(RenderScale::new(scale));
        memory_is_full.store(false, Ordering::SeqCst);
        let after_it_failed = edited.shown_at(RenderScale::new(scale));
        edited.eng.clear_caches();
        let cold = edited.shown_at(RenderScale::new(scale));
        assert!(while_it_fails != cold, "the failing tool was left out");
        after_it_failed == cold
    };
    let mut stale = Vec::new();
    for in_the_raw in [false, true] {
        for scale in [1.0, 0.5] {
            for read_by in [range_mask(), shows_the_probed.clone()] {
                if !kept_up_to_date(scale, in_the_raw, &read_by) {
                    stale.push((in_the_raw, scale, read_by.id.clone()));
                }
            }
        }
    }
    assert!(stale.is_empty(), "{stale:?}");
}

fn matte_moving_right_with_strength() -> ToolDef {
    filter(
        "test.matte",
        "output = \"mask\"\nmatte = true",
        "writes = { name = \"out\", format = \"r32f\" }",
        "fn run(ctx: PassCtx, p: Params) -> f32 { return clamp((f32(ctx.px.x) - 64.0 * p.strength) / 16.0, 0.0, 1.0); }",
    )
}

fn a_range_mask_follows_the_mask_around_it(around: &ToolDef, before_it: Option<&ToolDef>) {
    let (range, inside) = (range_mask(), halving());
    let mut tools = vec![around.clone(), range.clone(), inside.clone()];
    tools.extend(before_it.cloned());
    let red_beside_blue = crate::testing::rgb_source("red-beside-blue", PHOTO, |x, _| {
        [[0.8, 0.1, 0.1], [0.1, 0.1, 0.8]][(x >= PHOTO.w / 2) as usize]
    });
    let mut edited = Edited::of(red_beside_blue, &tools);
    let layer = |source: Instance| MaskLayer {
        source,
        combine: Combine::Add,
        density: 1.0,
        invert: false,
    };
    let mask = |source: Instance| Mask {
        layers: vec![layer(source)],
        modifiers: vec![],
        invert: false,
    };
    let source = edited.rec.instance(around);
    let around_id = source.id();
    let halved = StackEntry::Tool(edited.rec.instance(&inside));
    let range = edited.rec.instance(&range);
    let nested = (edited.rec.mask_stack("", mask(range))).with_entries(vec![halved]);
    let mut entries: Vec<_> = (before_it.into_iter())
        .map(|def| StackEntry::Tool(edited.rec.instance(def)))
        .collect();
    entries.push(StackEntry::Masked(nested));
    let outer = (edited.rec.mask_stack("", mask(source))).with_entries(entries);
    edited.push(StackEntry::Masked(outer));
    for strength in [0.2, 0.6] {
        edited.set(around_id, set_to("strength", strength));
        let kept_from_before = edited.shown_at(RenderScale::SOURCE);
        edited.eng.clear_caches();
        assert!(
            kept_from_before == edited.shown_at(RenderScale::SOURCE),
            "strength {strength}"
        );
    }
}

#[test]
fn a_range_mask_inside_a_matte_follows_edits_of_the_matte() {
    a_range_mask_follows_the_mask_around_it(&matte_moving_right_with_strength(), None);
}

#[test]
fn a_range_mask_after_a_tool_that_reads_the_coverage_follows_edits_of_the_mask_around_them() {
    let mut mask = matte_moving_right_with_strength();
    mask.tool.matte = false;
    let shows_the_coverage = filter(
        "test.coverage",
        "",
        "reads = [\"coverage\"]\nwrites = { name = \"out\", format = \"rgba32f\" }",
        "fn run(ctx: PassCtx, p: Params, coverage: texture_2d<f32>) -> vec4f { return vec4f(textureLoad(coverage, ctx.px, 0).rrr, 1.0); }",
    );
    a_range_mask_follows_the_mask_around_it(&mask, Some(&shows_the_coverage));
}

#[test]
fn only_an_edit_that_changes_the_plate_of_a_group_renders_again_what_its_entries_analyse() {
    let matte = matte_moving_right_with_strength();
    let widen = widening_mask_modifier();
    let probing = storing_the_brightness_it_sees(image_filter("test.probing", ""));
    let (range, inside) = (range_mask(), halving());
    let doing_nothing = filter(
        "test.coverage",
        "identity = \"at_defaults\"",
        "reads = [\"coverage\"]\nwrites = { name = \"out\", format = \"rgba32f\" }",
        "fn run(ctx: PassCtx, p: Params, coverage: texture_2d<f32>) -> vec4f { return vec4f(textureLoad(coverage, ctx.px, 0).rrr, 1.0); }",
    );
    let tools = [&matte, &widen, &probing, &range, &inside, &doing_nothing].map(ToolDef::clone);
    let red_beside_blue = crate::testing::rgb_source("red-beside-blue", PHOTO, |x, _| {
        [[0.8, 0.1, 0.1], [0.1, 0.1, 0.8]][(x >= PHOTO.w / 2) as usize]
    });
    let mut edited = Edited::of(red_beside_blue, &tools);
    let [source, modifier, probing, range, inside, doing_nothing] =
        [&matte, &widen, &probing, &range, &inside, &doing_nothing]
            .map(|def| edited.rec.instance(def));
    let (matte_id, modifier_id) = (source.id(), modifier.id());
    let mask = |source: Instance, modifiers: Vec<Instance>| Mask {
        layers: vec![MaskLayer {
            source,
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        }],
        modifiers,
        invert: false,
    };
    let nested = (edited.rec.mask_stack("", mask(range, vec![])))
        .with_entries(vec![StackEntry::Tool(inside)]);
    let group = (edited.rec.mask_stack("", mask(source, vec![modifier]))).with_entries(vec![
        StackEntry::Tool(doing_nothing),
        StackEntry::Tool(probing),
        StackEntry::Masked(nested),
    ]);
    let group_id = group.id();
    edited.push(StackEntry::Masked(group));
    edited.set(matte_id, set_to("strength", 0.4));

    let analysed_by_a_render = |edited: &Edited| {
        let analysed = || {
            [&edited.eng.probe_inputs, &edited.eng.range_inputs].map(|n| n.load(Ordering::Relaxed))
        };
        let before = analysed();
        let shown = edited.shown_at(RenderScale::SOURCE);
        let after = analysed();
        (shown, [after[0] - before[0], after[1] - before[1]])
    };
    let invert_the_group = |edited: &mut Edited| {
        edited.rec.edit(edited.eng.registry(), |rec| {
            let mask = &mut rec.find_mask_stack_mut(group_id).unwrap().mask;
            mask.invert = !mask.invert;
        })
    };
    assert_eq!(analysed_by_a_render(&edited).1, [1, 1], "a cold render");

    edited.set(modifier_id, set_to("strength", 0.5));
    let after_the_modifier = analysed_by_a_render(&edited).1;
    assert_eq!(after_the_modifier, [0, 0], "after a modifier edit");

    invert_the_group(&mut edited);
    let (kept_from_before, analysed) = analysed_by_a_render(&edited);
    assert_eq!(analysed, [1, 1], "after an invert edit");
    edited.eng.clear_caches();
    let cold = edited.shown_at(RenderScale::SOURCE);
    assert!(kept_from_before == cold, "after an invert edit");

    (edited.rec).edit(edited.eng.registry(), |rec| {
        rec.find_mut(matte_id).unwrap().set_enabled(false)
    });
    edited.shown_at(RenderScale::SOURCE);
    invert_the_group(&mut edited);
    let without_a_plate = analysed_by_a_render(&edited).1;
    assert_eq!(without_a_plate, [0, 0], "no matte runs, so no plate");
}

#[test]
fn a_raw_probe_that_ran_out_of_memory_leaves_no_uncorrected_photo_behind() {
    let memory_is_full = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut correcting = tool(
        "test.correcting",
        "input = \"mosaic\"",
        "[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"",
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return 0.5 * px; }",
    );
    let full = memory_is_full.clone();
    correcting.callbacks.set_frame_probe(FrameProbe {
        needed: None,
        compute: Arc::new(move |_, _| {
            Recorded::reading_everything(match full.load(Ordering::SeqCst) {
                true => Err(crate::tool::HookError {
                    reason: "the script's memory is full".into(),
                    fault: crate::tool::HookFault::OutOfMemory,
                }),
                false => Ok(ProbeValue {
                    stat: [0.0; 4],
                    data: vec![],
                }),
            })
        }),
    });
    let raw = crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.8);
    let (range, inside) = (range_mask(), halving());
    let demosaic = demosaic_showing(LIGHT_OF_THE_PHOTOSITE);
    let tools = [&demosaic, &correcting, &range, &inside].map(ToolDef::clone);
    let mut edited = Edited::of(raw, &tools);
    let [correcting, range] = [&correcting, &range].map(|def| edited.rec.instance(def));
    edited.push_raw(correcting);
    edited.under_a_mask(range, vec![], &inside);
    let shown_and_proxies_built = || {
        let shown = edited.shown_at(RenderScale::new(0.5));
        (shown, edited.eng.proxy_builds.load(Ordering::Relaxed))
    };
    let (uncorrected, built) = shown_and_proxies_built();
    assert_eq!(built, 1);
    let (still_uncorrected, built) = shown_and_proxies_built();
    assert_eq!(built, 1, "a tool that fails on every frame develops once");
    assert!(still_uncorrected == uncorrected);

    memory_is_full.store(false, Ordering::SeqCst);
    let (corrected, _) = shown_and_proxies_built();
    assert!(corrected != uncorrected, "the probe answers again");
    edited.eng.clear_caches();
    assert!(corrected == shown_and_proxies_built().0);
}

#[test]
fn a_stopped_render_asks_no_raw_probe_after_its_stop() {
    let asked = Arc::new(AtomicU64::new(0));
    let mut probing = tool(
        "test.probing",
        "input = \"mosaic\"",
        "[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"",
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }",
    );
    let counted = asked.clone();
    probing.callbacks.set_frame_probe(FrameProbe {
        needed: Some(Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            Err("no probe".to_string().into())
        })),
        compute: Arc::new(|_, _| unreachable!("a probe that failed computes nothing")),
    });
    let raw = crate::testing::mosaic_source("raw", PHOTO, Cfa::bayer("RGGB"), |_, _| 0.2);
    let demosaic = demosaic_showing(LIGHT_OF_THE_PHOTOSITE);
    let mut edited = Edited::of(raw, &[demosaic, probing.clone()]);
    let inst = edited.rec.instance(&probing);
    edited.push_raw(inst);
    let src = edited.eng.source(&edited.rec).unwrap();
    let res = edited.eng.resolve(&edited.rec);
    let failures_when_stopped_after = |raw_tools: usize| {
        let ctx = RenderCtx::new(&edited.eng, crate::lock::TurnClass::Interactive, None);
        let view = ReadView::whole(ReadScale::SOURCE);
        let switches = Switches::of(Purpose::Final);
        let stop = Some(Stop::BeforeStack { raw_tools });
        (ctx.run(&res, src.clone(), view, stop, switches, |_| Ok(()))).unwrap();
        (asked.load(Ordering::SeqCst), res.plan_failures().len())
    };
    assert_eq!(failures_when_stopped_after(0), (0, 0));
    assert_eq!(failures_when_stopped_after(1), (1, 1));
}

#[test]
fn a_unit_built_twice_at_once_is_kept_once() {
    let edited = Edited::with_tools(&[]);
    let key = || ShaderUnitKey::Internal(crate::internal::Internal::Resample);
    let build = || Ok(crate::internal::Internal::Resample.unit());
    let mut built_meanwhile = None;
    let built = (edited.eng).unit(key(), || {
        built_meanwhile = Some(edited.eng.unit(key(), build).unwrap());
        build()
    });
    let kept = edited.eng.unit(key(), build).unwrap();
    assert!(Arc::ptr_eq(&built_meanwhile.unwrap(), &kept));
    assert!(Arc::ptr_eq(&built.unwrap(), &kept));
}

#[test]
fn a_geometry_step_whose_tool_changed_is_not_shared_by_two_outputs() {
    let shorten = frame_shortening_geometry();
    let mut mirror = shorten.clone();
    mirror.tool.id = ToolId::new("test.mirror");
    (mirror.callbacks).set_inverse(Arc::new(|_, _, _| {
        Ok(Arc::new(|_, at| {
            Ok(at.iter().map(|p| Pt::new(1.0 - p.x, p.y)).collect())
        }))
    }));
    let mut edited = Edited::with_tools(&[shorten.clone(), mirror.clone()]);
    let id = edited.rec.alloc_id();
    let [from, to] = [&shorten, &mirror].map(|def| {
        let mut rec = edited.rec.clone();
        rec.edit(edited.eng.registry(), |rec| {
            rec.push(
                Place::Stack,
                StackEntry::Tool(Instance::for_test(id, def.id.clone())),
            )
        });
        rec
    });
    let map = (edited.eng.output_map(Caller::Plan, &from, &to).unwrap()).expect("both map");
    assert!(!map.is_identity());
}
