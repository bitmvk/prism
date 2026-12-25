use crate::common;
use common::*;
use prism_core::edit::{EditRecord, InstanceId, MaskLayer, Place, RawBlock, StackEntry};
use prism_core::engine::PHONE_CACHE_TOTAL;
use prism_core::geom::Mat3;
use prism_core::params::{
    ColorRamp, Curve, HueZones, HueZonesShape, ParamKind, ParamPath, ParamSpec, RampStop, RangeVal,
    Stroke, StrokePoint, WheelVal,
};
use prism_core::render::{Coverage, LinearIn, NEVER_STALE, Pixels, Render, Target, Working};
use prism_core::tool::{Blob, BlobData, InputKind, ToolDef, ToolKind, ToolOutput};
use prism_core::{
    Combine, Engine, ParamValue, Params, Pt, Rect, Region, RenderRequest, RenderScale, Size,
};
use std::rc::Rc;

const PHOTO: Size = Size::new(96, 64);
const FULL: RenderRequest = RenderRequest::full(RenderScale::SOURCE);
const CACHE_THAT_HOLDS_A_FEW_FRAMES: u64 = 6 << 20;
const TILE_SMALLER_THAN_THE_PHOTO: u32 = 64;
const LARGER_THAN_A_TILE: Size = Size::new(200, 160);

fn scene(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / PHOTO.w as f32, y as f32 / PHOTO.h as f32);
    let edge = if (x / 11 + y / 7).is_multiple_of(2) {
        0.22
    } else {
        0.0
    };
    [
        0.1 + 0.6 * u + edge,
        0.05 + 0.5 * v + edge,
        0.3 + 0.2 * (u - v),
    ]
}

fn wavy_stroke(row: usize, strokes: usize) -> Stroke {
    let y = (0.05 + 0.6 * row as f32 / strokes as f32).min(0.9);
    Stroke {
        points: (0..9)
            .map(|k| StrokePoint {
                at: Pt::new(
                    0.05 + 0.11 * k as f32,
                    y + if k % 2 == 0 { 0.0 } else { 0.03 },
                ),
                pressure: 1.0,
            })
            .collect(),
        radius: 0.05,
        hardness: 0.4,
        flow: 0.7,
        erase: row % 5 == 4,
    }
}

fn blob(channels: u8, size: Size, value: impl Fn(u32) -> f32) -> Blob {
    Blob {
        width: size.w,
        height: size.h,
        channels,
        data: BlobData::F32(
            (0..size.w * size.h * u32::from(channels))
                .map(value)
                .collect(),
        ),
    }
}

fn half_covered_bitmaps() -> [Blob; 2] {
    let size = Size::new(8, 6);
    [
        blob(1, size, |i| (i % 8 < 4) as u32 as f32),
        blob(1, size, |i| (i / 8 < 3) as u32 as f32),
    ]
}

fn cubes() -> [Blob; 2] {
    let corner = |i: u32| {
        let (texel, channel) = (i / 3, i % 3);
        ((texel >> channel) & 1) as f32
    };
    let size = Size::new(2, 4);
    [
        blob(3, size, corner),
        blob(3, size, move |i| corner(i).powi(2) * 0.8 + 0.1),
    ]
}

fn values_across(kind: &ParamKind) -> Vec<ParamValue> {
    use ParamValue as V;
    let far = |default: f32, min: f32, max: f32, share: f32| match max - default >= default - min {
        true => default + (max - default) * share,
        false => default - (default - min) * share,
    };
    match kind {
        ParamKind::Float {
            default, min, max, ..
        } => vec![
            V::Float(far(*default, *min, *max, 0.3)),
            V::Float(far(*default, *min, *max, 0.45)),
            V::Float(*min),
            V::Float(*default),
        ],
        ParamKind::Int { min, max, .. } => vec![V::Int((min + 1).min(*max)), V::Int(*max)],
        ParamKind::Bool { default } => vec![V::Bool(!default), V::Bool(*default)],
        ParamKind::Enum { options, .. } => {
            (options.iter().rev().map(|o| V::Enum(o.key.clone()))).collect()
        }
        ParamKind::Range { max, .. } => [(0.1, 0.5), (0.3, 0.6)]
            .map(|(lo, hi)| {
                V::Range(RangeVal {
                    lo: lo * max,
                    hi: hi * max,
                    feather: 0.1 * max,
                })
            })
            .to_vec(),
        ParamKind::Color { .. } => vec![V::Color([0.6, 0.3, 0.2]), V::Color([0.1, 0.4, 0.5])],
        ParamKind::Wheel { .. } => [(30.0, 0.5, 0.0), (200.0, 0.3, 0.1)]
            .map(|(hue, sat, lum)| V::Wheel(WheelVal { hue, sat, lum }))
            .to_vec(),
        ParamKind::HueZones { .. } => [
            (HueZonesShape::Split, 40.0),
            (HueZonesShape::Analogous, 200.0),
        ]
        .map(|(shape, angle)| V::HueZones(HueZones { shape, angle }))
        .to_vec(),
        ParamKind::Curve { .. } => [0.7, 0.4]
            .map(|middle| {
                V::Curve(Curve {
                    points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, middle), Pt::new(1.0, 1.0)],
                })
            })
            .into_iter()
            .chain([kind.default_value()])
            .collect(),
        ParamKind::Gradient { .. } => [[0.1, 0.2, 0.5], [0.5, 0.1, 0.1]]
            .map(|dark| {
                let stop = |pos, color| RampStop { pos, color };
                V::Gradient(ColorRamp {
                    stops: vec![stop(0.0, dark), stop(1.0, [0.9, 0.8, 0.7])],
                })
            })
            .to_vec(),
        ParamKind::Matrix3 { .. } => [1.2, 0.8]
            .map(|red| V::Matrix3(Mat3::diag([red, 1.0, 1.0])))
            .to_vec(),
        ParamKind::Point { .. } => vec![V::Point(Pt::new(0.3, 0.2)), V::Point(Pt::new(0.6, 0.4))],
        ParamKind::Rect { .. } => [0.1, 0.2]
            .map(|at| V::Rect(Rect::new(Pt::new(at, at), Pt::new(0.7, 0.5))))
            .to_vec(),
        ParamKind::Strokes => [2, 3]
            .map(|n| V::from((0..n).map(|i| wavy_stroke(i, n)).collect::<Vec<_>>()))
            .to_vec(),
        ParamKind::Lut3d => cubes().map(|b| srgb_lut(&b)).to_vec(),
        ParamKind::Blob => half_covered_bitmaps()
            .map(|b| V::Blob(Some(b.content_ref())))
            .to_vec(),
        ParamKind::Text { .. } => vec![V::Text("a".into()), V::Text(String::new())],
        ParamKind::Struct { fields } => vec![V::Struct(
            fields
                .iter()
                .map(|f| (f.key.clone(), first_value(f)))
                .collect(),
        )],
        ParamKind::List { default_len, .. } if *default_len == 0 => Vec::new(),
        ParamKind::List {
            item, default_len, ..
        } => (values_across(item).into_iter())
            .map(|v| V::List(vec![v; *default_len]))
            .collect(),
    }
}

fn first_value(spec: &ParamSpec) -> ParamValue {
    values_across(&spec.kind)
        .into_iter()
        .next()
        .unwrap_or_else(|| spec.kind.default_value())
}

struct DraggedParam {
    path: ParamPath,
    values: Vec<ParamValue>,
}

fn every_param(def: &ToolDef) -> Vec<DraggedParam> {
    let allowed = |path: ParamPath, kind: &ParamKind| DraggedParam {
        values: (values_across(kind).into_iter())
            .filter(|v| def.check_param(&path, v).is_ok())
            .collect(),
        path,
    };
    (def.params.iter())
        .flat_map(|spec| {
            let path = ParamPath::key(&spec.key);
            match &spec.kind {
                ParamKind::Struct { fields } => (fields.iter())
                    .map(|f| allowed(path.clone().field(&f.key), &f.kind))
                    .collect(),
                kind => vec![allowed(path, kind)],
            }
        })
        .collect()
}

fn write(params: &mut Params, path: &ParamPath, value: &ParamValue) {
    let mut dotted = path.to_string();
    match dotted.find('.') {
        Some(dot) => {
            let field = dotted.split_off(dot + 1);
            dotted.pop();
            set_field(params, &dotted, &field, value.clone());
        }
        None => params.set(&dotted, value.clone()),
    }
}

fn with_every_param_changed(def: &ToolDef, params: &mut Params) {
    for param in every_param(def) {
        if let Some(value) = param.values.first() {
            write(params, &param.path, value);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    OnTheStack,
    InAGroup,
    InAGroupWithACoverageReader,
    InAGroupInsideAGroup,
    AsTheMaskOfAGroup,
    AsTheMaskOfACoverageReader,
    AsTheModifierOfAGroup,
    AsARawTool,
    AsTheDemosaic,
}

impl Spot {
    fn every_spot_of(def: &ToolDef) -> &'static [Spot] {
        match (&def.kind, def.input, def.output) {
            (ToolKind::Demosaic(_), ..) => &[Spot::AsTheDemosaic],
            (_, InputKind::Mosaic, _) => &[Spot::AsARawTool],
            (_, InputKind::Mask, _) => &[Spot::AsTheModifierOfAGroup],
            (_, _, ToolOutput::Mask) => {
                &[Spot::AsTheMaskOfAGroup, Spot::AsTheMaskOfACoverageReader]
            }
            (ToolKind::Geometry(_), ..) => &[Spot::OnTheStack],
            _ => &[
                Spot::OnTheStack,
                Spot::InAGroup,
                Spot::InAGroupWithACoverageReader,
                Spot::InAGroupInsideAGroup,
            ],
        }
    }

    fn needs_a_mosaic(self) -> bool {
        matches!(self, Spot::AsARawTool | Spot::AsTheDemosaic)
    }
}

fn tone(eng: &Engine, rec: &mut EditRecord, exposure: f32) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", exposure);
        set_field(p, "tone", "shadows", 30.0f32);
    }))
}

fn grain(eng: &Engine, rec: &mut EditRecord) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "bitmvk.grain", |p| {
        p.set("amount", 60.0f32);
    }))
}

fn radial(eng: &Engine, rec: &mut EditRecord) -> MaskLayer {
    layer(inst(eng, rec, "bitmvk.mask.radial", |_| {}), Combine::Add)
}

fn feather(eng: &Engine, rec: &mut EditRecord) -> prism_core::Instance {
    inst(eng, rec, "bitmvk.mask.feather", |p| p.set("radius", 6.0f32))
}

fn push_group(
    eng: &Engine,
    rec: &mut EditRecord,
    layers: Vec<MaskLayer>,
    modifiers: Vec<prism_core::Instance>,
    entries: Vec<StackEntry>,
) -> InstanceId {
    let mut group = masked(rec, "group", layers, entries);
    group.mask.modifiers = modifiers;
    let id = group.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Masked(group))
    });
    id
}

fn source_for(spot: Spot, name: &str) -> prism_core::io::SourceImage {
    match spot.needs_a_mosaic() {
        true => mosaic_of_rgb(name, PHOTO, prism_core::io::Cfa::bayer("RGGB"), scene),
        false => rgb_source(name, PHOTO, scene),
    }
}

fn photo_with(eng: &Engine, def: &ToolDef, spot: Spot, name: &str) -> (Photo, InstanceId) {
    let mut rec = add_photo(eng, source_for(spot, name));
    rec.edit(eng.registry(), |rec| {
        for b in half_covered_bitmaps().into_iter().chain(cubes()) {
            rec.put_blob(b);
        }
    });
    let dragged = inst(eng, &mut rec, &def.id.0, |p| {
        with_every_param_changed(def, p)
    });
    let id = dragged.id();
    if spot.needs_a_mosaic() {
        let bilinear = rec.raw().expect("a mosaic develops").demosaic.clone();
        let raw = match spot {
            Spot::AsTheDemosaic => RawBlock {
                demosaic: dragged,
                tools: Vec::new(),
            },
            _ => RawBlock {
                demosaic: bilinear,
                tools: vec![dragged],
            },
        };
        rec.edit(eng.registry(), |rec| rec.set_raw(Some(raw)));
        return (rec, id);
    }
    let before = tone(eng, &mut rec, 0.3);
    rec.edit(eng.registry(), |rec| rec.push(Place::Stack, before));
    let mut layers = vec![radial(eng, &mut rec)];
    let mut modifiers = vec![feather(eng, &mut rec)];
    let mut entries = vec![tone(eng, &mut rec, 0.8)];
    match spot {
        Spot::OnTheStack => {
            rec.edit(eng.registry(), |rec| {
                rec.push(Place::Stack, StackEntry::Tool(dragged))
            });
        }
        Spot::InAGroup => {
            entries.push(StackEntry::Tool(dragged));
            entries.push(tone(eng, &mut rec, -0.2));
        }
        Spot::InAGroupWithACoverageReader => {
            entries.insert(0, grain(eng, &mut rec));
            entries.push(StackEntry::Tool(dragged));
        }
        Spot::InAGroupInsideAGroup => {
            let inner_layers = vec![layer(
                inst(eng, &mut rec, "bitmvk.mask.linear", |_| {}),
                Combine::Add,
            )];
            let inner_entries = vec![tone(eng, &mut rec, 0.4), StackEntry::Tool(dragged)];
            entries.push(StackEntry::Masked(masked(
                &mut rec,
                "inner",
                inner_layers,
                inner_entries,
            )));
        }
        Spot::AsTheMaskOfAGroup => layers.insert(0, layer(dragged, Combine::Add)),
        Spot::AsTheMaskOfACoverageReader => {
            layers.insert(0, layer(dragged, Combine::Add));
            entries.push(grain(eng, &mut rec));
        }
        Spot::AsTheModifierOfAGroup => modifiers = vec![dragged],
        Spot::AsARawTool | Spot::AsTheDemosaic => {
            unreachable!("a raw spot returned above")
        }
    }
    if spot != Spot::OnTheStack {
        push_group(eng, &mut rec, layers, modifiers, entries);
    }
    let after = tone(eng, &mut rec, 0.1);
    rec.edit(eng.registry(), |rec| rec.push(Place::Stack, after));
    (rec, id)
}

fn bits(pixels: &Pixels<LinearIn>) -> Vec<[u32; 4]> {
    pixels.data.iter().map(|p| p.map(f32::to_bits)).collect()
}

fn dragged_frame(
    eng: &Engine,
    rec: &EditRecord,
    request: RenderRequest,
    dragged: InstanceId,
) -> Vec<[u32; 4]> {
    let live = Render::live_preview(request, dragged, NEVER_STALE);
    bits(
        &(eng.render(rec, &live, Working))
            .unwrap_or_else(|e| panic!("{e}"))
            .0,
    )
}

fn dispatches_of_a_live_frame(
    eng: &Engine,
    rec: &EditRecord,
    request: RenderRequest,
    dragged: InstanceId,
    read_back: impl Target,
) -> u32 {
    let live = Render::live_preview(request, dragged, NEVER_STALE);
    let (_, stats) = (eng.render(rec, &live, read_back)).unwrap_or_else(|e| panic!("{e}"));
    stats.dispatches
}

fn settled_frame(eng: &Engine, rec: &EditRecord, request: RenderRequest) -> Vec<[u32; 4]> {
    let settled = Render::preview(request, NEVER_STALE);
    bits(
        &(eng.render(rec, &settled, Working))
            .unwrap_or_else(|e| panic!("{e}"))
            .0,
    )
}

fn group_masked_by(rec: &EditRecord, tool: InstanceId) -> Option<InstanceId> {
    rec.stack().iter().find_map(|entry| match entry {
        StackEntry::Masked(group) => {
            let layers = group.mask.layers.iter().map(|l| l.source.id());
            let modifiers = group.mask.modifiers.iter().map(|m| m.id());
            (layers.chain(modifiers).any(|at| at == tool)).then_some(group.id())
        }
        StackEntry::Tool(_) => None,
    })
}

fn overlay(eng: &Engine, rec: &EditRecord, group: InstanceId, render: &Render) -> Vec<u32> {
    let ((_, covered), _) =
        (eng.render(rec, render, Coverage(group))).unwrap_or_else(|e| panic!("{e}"));
    covered.into_iter().map(f32::to_bits).collect()
}

fn with_the_same_sources_and_compiled_shaders(eng: &Engine) -> Engine {
    eng.with_registry(registry()).engine
}

struct ColdRender {
    photo: Vec<[u32; 4]>,
    overlay_of_the_dragged_mask: Option<Vec<u32>>,
}

struct DragsAndColdRenders {
    warm: Engine,
    cold: Engine,
}

impl DragsAndColdRenders {
    fn new(cache_total: u64, preferred_tile: Option<u32>) -> Self {
        let warm = engine_whose_renders_repeat_bit_for_bit();
        warm.set_cache_budget(cache_total);
        if let Some(side) = preferred_tile {
            warm.set_preferred_tile(side);
        }
        let cold = with_the_same_sources_and_compiled_shaders(&warm);
        Self { warm, cold }
    }

    fn cold_render(&self, rec: &EditRecord, dragged: InstanceId) -> ColdRender {
        let overlay_of_the_dragged_mask = group_masked_by(rec, dragged).map(|group| {
            self.cold.clear_caches();
            let cold = Render::preview(FULL, NEVER_STALE);
            overlay(&self.cold, rec, group, &cold)
        });
        self.cold.clear_caches();
        ColdRender {
            photo: settled_frame(&self.cold, rec, FULL),
            overlay_of_the_dragged_mask,
        }
    }

    fn check(&self, rec: &EditRecord, dragged: InstanceId, what: &dyn Fn() -> String) {
        self.check_against(&self.cold_render(rec, dragged), rec, dragged, what);
    }

    fn check_against(
        &self,
        cold: &ColdRender,
        rec: &EditRecord,
        dragged: InstanceId,
        what: &dyn Fn() -> String,
    ) {
        if let Some(group) = group_masked_by(rec, dragged) {
            let live = Render::live_preview(FULL, dragged, NEVER_STALE);
            let live = overlay(&self.warm, rec, group, &live);
            assert!(
                Some(live) == cold.overlay_of_the_dragged_mask,
                "{}: a dragged overlay is stale",
                what()
            );
        }
        let live = dragged_frame(&self.warm, rec, FULL, dragged);
        assert!(live == cold.photo, "{}: a dragged frame is stale", what());
    }

    fn check_settled(&self, cold: &ColdRender, rec: &EditRecord, what: &dyn Fn() -> String) {
        let settled = settled_frame(&self.warm, rec, FULL);
        assert!(
            settled == cold.photo,
            "{}: the frame after the drag is stale",
            what()
        );
    }

    fn drag_every_param_of(&self, def: &ToolDef, spot: Spot) {
        let name = format!("live-drag-{}-{spot:?}", def.id);
        let (mut rec, id) = photo_with(&self.warm, def, spot, &name);
        let busy = rec.find(id).expect("the dragged tool").params().clone();
        let busy_cold = Rc::new(self.cold_render(&rec, id));
        for DraggedParam { path, values } in every_param(def) {
            let mut cold = busy_cold.clone();
            for value in &values {
                rec.edit(self.warm.registry(), |rec| {
                    let mut params = (rec.find_mut(id).expect("the dragged tool"))
                        .params_checked_on_drop(self.warm.registry());
                    write(&mut params, &path, value);
                });
                let is_busy = *rec.find(id).expect("the dragged tool").params() == busy;
                cold = match is_busy {
                    true => busy_cold.clone(),
                    false => Rc::new(self.cold_render(&rec, id)),
                };
                self.check_against(&cold, &rec, id, &|| {
                    format!("{} {spot:?}, {path} at {value:?}", def.id)
                });
            }
            self.check_settled(&cold, &rec, &|| format!("{} {spot:?}, {path}", def.id));
            rec.edit(self.warm.registry(), |rec| {
                *(rec.find_mut(id).expect("the dragged tool"))
                    .params_checked_on_drop(self.warm.registry()) = busy.clone();
            });
            self.check_against(&busy_cold, &rec, id, &|| {
                format!("{} {spot:?}, {path} put back", def.id)
            });
        }
    }

    fn drag_every_param_of_every_tool(&self, spots: impl Fn(Spot) -> bool) {
        let registry = registry();
        for def in registry.tools() {
            for spot in Spot::every_spot_of(def) {
                if spots(*spot) {
                    self.drag_every_param_of(def, *spot);
                }
            }
        }
    }
}

fn is_outside_a_group(spot: Spot) -> bool {
    matches!(
        spot,
        Spot::OnTheStack | Spot::AsARawTool | Spot::AsTheDemosaic
    )
}

#[test]
fn dragging_any_param_of_any_tool_outside_a_group_shows_what_a_cold_render_shows() {
    DragsAndColdRenders::new(PHONE_CACHE_TOTAL, None)
        .drag_every_param_of_every_tool(is_outside_a_group);
}

#[test]
fn dragging_any_param_of_any_tool_inside_a_group_shows_what_a_cold_render_shows() {
    DragsAndColdRenders::new(PHONE_CACHE_TOTAL, None)
        .drag_every_param_of_every_tool(|spot| !is_outside_a_group(spot));
}

#[test]
fn dragging_any_param_shows_what_a_cold_render_shows_when_the_caches_are_almost_full() {
    DragsAndColdRenders::new(
        CACHE_THAT_HOLDS_A_FEW_FRAMES,
        Some(TILE_SMALLER_THAN_THE_PHOTO),
    )
    .drag_every_param_of_every_tool(|_| true);
}

struct MattedGroup {
    rec: Photo,
    group: InstanceId,
    subject: InstanceId,
    brush: InstanceId,
    inner_tone: InstanceId,
}

fn matted_group(eng: &Engine) -> MattedGroup {
    let source = source_for(Spot::InAGroup, "live-drag-matted-group");
    let mut rec = add_photo(eng, source);
    let [bitmap, _] = half_covered_bitmaps();
    let bitmap = rec.edit(eng.registry(), |rec| rec.put_blob(bitmap));
    let subject = inst(eng, &mut rec, "bitmvk.mask.subject", |p| {
        p.set("bitmap", ParamValue::Blob(Some(bitmap)))
    });
    let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", vec![wavy_stroke(0, 2), wavy_stroke(1, 2)])
    });
    let (subject_id, brush_id) = (subject.id(), brush.id());
    let before = tone(eng, &mut rec, 0.3);
    rec.edit(eng.registry(), |rec| rec.push(Place::Stack, before));
    let first = tone(eng, &mut rec, 0.8);
    let second = tone(eng, &mut rec, -0.4);
    let inner_tone = second.id();
    let modifiers = vec![feather(eng, &mut rec)];
    let group = push_group(
        eng,
        &mut rec,
        vec![
            layer(subject, Combine::Add),
            layer(brush, Combine::Subtract),
        ],
        modifiers,
        vec![first, second],
    );
    MattedGroup {
        rec,
        group,
        subject: subject_id,
        brush: brush_id,
        inner_tone,
    }
}

fn change_group(
    eng: &Engine,
    rec: &mut EditRecord,
    group: InstanceId,
    f: impl FnOnce(&mut prism_core::edit::MaskStack),
) {
    rec.edit(eng.registry(), |rec| {
        f(rec.find_mask_stack_mut(group).expect("the group"))
    });
}

#[test]
fn dragging_a_layer_an_inner_tool_or_the_opacity_of_a_matted_group_shows_what_a_cold_render_shows()
{
    for cache_total in [PHONE_CACHE_TOTAL, CACHE_THAT_HOLDS_A_FEW_FRAMES] {
        let both = DragsAndColdRenders::new(cache_total, None);
        let MattedGroup {
            mut rec,
            group,
            subject,
            brush,
            inner_tone,
        } = matted_group(&both.warm);
        let registry = both.warm.registry();
        for step in [0.9f32, 0.5, 0.2, 0.7] {
            for (at, id) in [(0, subject), (1, brush)] {
                change_group(&both.warm, &mut rec, group, |g| {
                    g.mask.layers[at].density = step
                });
                both.check(&rec, id, &|| format!("density {step} of layer {at}"));
            }
            change_group(&both.warm, &mut rec, group, |g| g.opacity = step);
            both.check(&rec, group, &|| format!("group opacity {step}"));
            rec.edit(registry, |rec| {
                let inst = rec.find_mut(inner_tone).expect("the inner tone");
                set_field(
                    &mut inst.params_checked_on_drop(registry),
                    "tone",
                    "exposure",
                    step,
                );
            });
            both.check(&rec, inner_tone, &|| format!("inner exposure {step}"));
            rec.edit(registry, |rec| {
                (rec.find_mut(subject).expect("the subject"))
                    .params_checked_on_drop(registry)
                    .set("feather", 10.0 * step);
            });
            both.check(&rec, subject, &|| format!("subject feather {step}"));
            rec.edit(registry, |rec| {
                let strokes: Vec<Stroke> = (0..(10.0 * step) as usize)
                    .map(|i| wavy_stroke(i, 9))
                    .collect();
                (rec.find_mut(brush).expect("the brush"))
                    .params_checked_on_drop(registry)
                    .set("strokes", strokes);
            });
            both.check(&rec, brush, &|| format!("{step} of the strokes painted"));
            change_group(&both.warm, &mut rec, group, |g| {
                g.mask.layers[1].invert = !g.mask.layers[1].invert
            });
            both.check(&rec, brush, &|| format!("brush inverted at {step}"));
            change_group(&both.warm, &mut rec, group, |g| {
                g.mask.invert = !g.mask.invert
            });
            both.check(&rec, group, &|| format!("mask inverted at {step}"));
        }
        both.check_settled(&both.cold_render(&rec, group), &rec, &|| {
            "the matted group".into()
        });
    }
}

const FIT_ON_A_PHONE: Size = Size::new(1440, 960);
const FIT_ON_A_HALF_SIZE_PHONE: Size = Size::new(720, 480);
const ZOOMED_IN_ON: Size = Size::new(3072, 2304);
const ON_SCREEN_WHEN_ZOOMED_IN: Region = Region::new(1024, 256, 1280, 1792);
const PIXELS_OF_A_PHONE_PER_PIXEL_OF_HALF_ITS_SIZE: u64 = 4;

struct DragView {
    name: &'static str,
    cache_total: u64,
    preferred_tile: u32,
    photo: Size,
    request: RenderRequest,
    overlay_request: RenderRequest,
}

const THE_ZOOMED_PHOTO_AT_FIT: RenderRequest = RenderRequest::full(RenderScale::new(
    FIT_ON_A_PHONE.w as f32 / ZOOMED_IN_ON.w as f32,
));

static DRAG_VIEWS: [DragView; 3] = [
    DragView {
        name: "phone",
        cache_total: PHONE_CACHE_TOTAL / PIXELS_OF_A_PHONE_PER_PIXEL_OF_HALF_ITS_SIZE,
        preferred_tile: 1024,
        photo: FIT_ON_A_HALF_SIZE_PHONE,
        request: FULL,
        overlay_request: FULL,
    },
    DragView {
        name: "low-RAM phone",
        cache_total: 256 << 20,
        preferred_tile: 1024,
        photo: FIT_ON_A_PHONE,
        request: FULL,
        overlay_request: FULL,
    },
    DragView {
        name: "6 GB phone zoomed in",
        cache_total: 384 << 20,
        preferred_tile: 1024,
        photo: ZOOMED_IN_ON,
        request: RenderRequest {
            region: Some(ON_SCREEN_WHEN_ZOOMED_IN),
            ..FULL
        },
        overlay_request: THE_ZOOMED_PHOTO_AT_FIT,
    },
];
const FRAMES_UNTIL_A_DRAG_IS_STEADY: usize = 3;

struct MeasuredDrag {
    what: &'static str,
    build: fn(&Engine, &mut EditRecord) -> InstanceId,
    step: Step,
    shows: Shows,
    steady_dispatches_in_each_view: [u32; DRAG_VIEWS.len()],
}

enum Step {
    Param(fn(&mut Params, f32)),
    LayerDensity,
}

#[derive(Clone, Copy)]
enum Shows {
    ThePhoto,
    TheOverlayThenThePhoto,
}

fn noise_reduction(eng: &Engine, rec: &mut EditRecord) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "bitmvk.noise_reduction", |p| {
        p.set("luminance", 40.0f32);
    }))
}

fn noise_reduction_and_tone_under_a_feathered_layer(
    eng: &Engine,
    rec: &mut EditRecord,
) -> [InstanceId; 3] {
    let entries = vec![
        noise_reduction(eng, rec),
        StackEntry::Tool(inst(eng, rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", 0.5f32)
        })),
    ];
    let tone = entries[1].id();
    let modifier = inst(eng, rec, "bitmvk.mask.feather", |_| {});
    let feather = modifier.id();
    let radial = radial(eng, rec);
    let radial_id = radial.source.id();
    push_group(eng, rec, vec![radial], vec![modifier], entries);
    [tone, feather, radial_id]
}

fn on_the_stack(eng: &Engine, rec: &mut EditRecord, tool: StackEntry) -> InstanceId {
    let id = tool.id();
    rec.edit(eng.registry(), |rec| rec.push(Place::Stack, tool));
    id
}

fn tones_under_a_subject_and_a_brush(eng: &Engine, rec: &mut EditRecord) -> [InstanceId; 3] {
    let [bitmap, _] = half_covered_bitmaps();
    let bitmap = rec.edit(eng.registry(), |rec| rec.put_blob(bitmap));
    let subject = inst(eng, rec, "bitmvk.mask.subject", |p| {
        p.set("bitmap", ParamValue::Blob(Some(bitmap)))
    });
    let brush = inst(eng, rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", vec![wavy_stroke(0, 9)])
    });
    let entries = vec![tone(eng, rec, 0.5)];
    let dragged = [entries[0].id(), brush.id(), subject.id()];
    let layers = vec![layer(subject, Combine::Add), layer(brush, Combine::Add)];
    push_group(eng, rec, layers, Vec::new(), entries);
    dragged
}

fn paint_strokes(params: &mut Params, share: f32) {
    let painted = (share * 9.0) as usize;
    let strokes: Vec<Stroke> = (0..painted).map(|i| wavy_stroke(i, 9)).collect();
    params.set("strokes", strokes);
}

fn a_radial_over_a_subject(eng: &Engine, rec: &mut EditRecord) -> InstanceId {
    let [bitmap, _] = half_covered_bitmaps();
    let bitmap = rec.edit(eng.registry(), |rec| rec.put_blob(bitmap));
    let subject = inst(eng, rec, "bitmvk.mask.subject", |p| {
        p.set("bitmap", ParamValue::Blob(Some(bitmap)))
    });
    let radial = radial(eng, rec);
    let dragged = radial.source.id();
    let entries = vec![tone(eng, rec, 0.5)];
    let layers = vec![layer(subject, Combine::Add), radial];
    push_group(eng, rec, layers, Vec::new(), entries);
    dragged
}

const MEASURED_DRAGS: [MeasuredDrag; 22] = [
    MeasuredDrag {
        what: "Radial Center over a Subject",
        build: a_radial_over_a_subject,
        step: Step::Param(|p, at| p.set("center", Pt::new(0.3 + 0.2 * at, 0.3))),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [16, 64, 16],
    },
    MeasuredDrag {
        what: "Radial Center over a Subject with the overlay",
        build: a_radial_over_a_subject,
        step: Step::Param(|p, at| p.set("center", Pt::new(0.3 + 0.2 * at, 0.3))),
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [19, 80, 36],
    },
    MeasuredDrag {
        what: "Subject Shift Edge from 0",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::Param(|p, at| p.set("shift", 6.0 * at - 2.0)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [29, 136, 29],
    },
    MeasuredDrag {
        what: "Tone Exposure under a Subject and a Brush",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[0],
        step: Step::Param(|p, at| set_field(p, "tone", "exposure", at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [3, 12, 3],
    },
    MeasuredDrag {
        what: "Painting a Brush over a Subject",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[1],
        step: Step::Param(paint_strokes),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [21, 78, 21],
    },
    MeasuredDrag {
        what: "Tone Exposure in [Noise Reduction, Tone] under Feather Mask",
        build: |eng, rec| noise_reduction_and_tone_under_a_feathered_layer(eng, rec)[0],
        step: Step::Param(|p, at| set_field(p, "tone", "exposure", at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [2, 4, 8],
    },
    MeasuredDrag {
        what: "Feather radius over [Noise Reduction, Tone]",
        build: |eng, rec| noise_reduction_and_tone_under_a_feathered_layer(eng, rec)[1],
        step: Step::Param(|p, at| p.set("radius", 10.0 + 15.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [6, 12, 24],
    },
    MeasuredDrag {
        what: "Brush Size with 30 strokes",
        build: |eng, rec| {
            const STROKES: usize = 30;
            let brush = inst(eng, rec, "bitmvk.mask.brush", |p| {
                let strokes: Vec<Stroke> = (0..STROKES).map(|i| wavy_stroke(i, STROKES)).collect();
                p.set("strokes", strokes);
            });
            let id = brush.id();
            let entries = vec![tone(eng, rec, 0.5)];
            push_group(
                eng,
                rec,
                vec![layer(brush, Combine::Add)],
                Vec::new(),
                entries,
            );
            id
        },
        step: Step::Param(|p, at| p.set("size", 0.02 + 0.1 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [2, 8, 24],
    },
    MeasuredDrag {
        what: "Presence Vibrance with all of Presence on",
        build: |eng, rec| {
            let presence = inst(eng, rec, "bitmvk.presence", |p| {
                for key in ["texture", "clarity", "dehaze", "vibrance", "saturation"] {
                    set_field(p, "presence", key, 20.0f32);
                }
            });
            on_the_stack(eng, rec, StackEntry::Tool(presence))
        },
        step: Step::Param(|p, at| set_field(p, "presence", "vibrance", 10.0 + 50.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [1, 4, 12],
    },
    MeasuredDrag {
        what: "Noise Reduction Luminance",
        build: |eng, rec| {
            let nr = noise_reduction(eng, rec);
            on_the_stack(eng, rec, nr)
        },
        step: Step::Param(|p, at| p.set("luminance", 10.0 + 60.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [1, 4, 16],
    },
    MeasuredDrag {
        what: "Blur Amount",
        build: |eng, rec| {
            let blur = inst(eng, rec, "bitmvk.blur", |p| {
                p.set("radius", 5.0f32);
                p.set("amount", 80.0f32);
            });
            on_the_stack(eng, rec, StackEntry::Tool(blur))
        },
        step: Step::Param(|p, at| p.set("amount", 10.0 + 60.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [1, 2, 4],
    },
    MeasuredDrag {
        what: "Sharpen Amount",
        build: |eng, rec| {
            let sharpen = inst(eng, rec, "bitmvk.sharpen", |p| p.set("amount", 50.0f32));
            on_the_stack(eng, rec, StackEntry::Tool(sharpen))
        },
        step: Step::Param(|p, at| p.set("amount", 10.0 + 60.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [1, 2, 4],
    },
    MeasuredDrag {
        what: "Subject density",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::LayerDensity,
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [15, 60, 15],
    },
    MeasuredDrag {
        what: "Subject density with the overlay",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::LayerDensity,
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [18, 72, 31],
    },
    MeasuredDrag {
        what: "Subject Edge Contrast with the overlay",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::Param(|p, at| p.set("contrast", 60.0 * at)),
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [31, 128, 48],
    },
    MeasuredDrag {
        what: "Subject Shift Edge with the overlay",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::Param(|p, at| p.set("shift", 5.0 * at)),
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [32, 136, 53],
    },
    MeasuredDrag {
        what: "Subject Shift Edge",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::Param(|p, at| p.set("shift", 5.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [29, 116, 29],
    },
    MeasuredDrag {
        what: "Subject Feather",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
        step: Step::Param(|p, at| p.set("feather", 10.0 + 10.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [29, 136, 34],
    },
    MeasuredDrag {
        what: "Painting a Brush over a Subject with the overlay",
        build: |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[1],
        step: Step::Param(paint_strokes),
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [24, 108, 55],
    },
    MeasuredDrag {
        what: "Radial density over [Noise Reduction, Tone] with the overlay",
        build: |eng, rec| noise_reduction_and_tone_under_a_feathered_layer(eng, rec)[2],
        step: Step::LayerDensity,
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [14, 28, 60],
    },
    MeasuredDrag {
        what: "Feather radius over [Noise Reduction, Tone] with the overlay",
        build: |eng, rec| noise_reduction_and_tone_under_a_feathered_layer(eng, rec)[1],
        step: Step::Param(|p, at| p.set("radius", 10.0 + 15.0 * at)),
        shows: Shows::TheOverlayThenThePhoto,
        steady_dispatches_in_each_view: [12, 24, 52],
    },
    MeasuredDrag {
        what: "Blur Radius",
        build: |eng, rec| {
            let blur = inst(eng, rec, "bitmvk.blur", |p| p.set("radius", 5.0f32));
            on_the_stack(eng, rec, StackEntry::Tool(blur))
        },
        step: Step::Param(|p, at| p.set("radius", 10.0 + 6.0 * at)),
        shows: Shows::ThePhoto,
        steady_dispatches_in_each_view: [12, 24, 48],
    },
];

const A_LAYER_MASKS_A_GROUP: &str = "the dragged layer masks a group";

fn apply_step(eng: &Engine, rec: &mut EditRecord, dragged: InstanceId, step: &Step, at: f32) {
    match step {
        Step::Param(step) => rec.edit(eng.registry(), |rec| {
            let tool = rec.find_mut(dragged).expect("the dragged tool");
            step(&mut tool.params_checked_on_drop(eng.registry()), at)
        }),
        Step::LayerDensity => {
            let group = group_masked_by(rec, dragged).expect(A_LAYER_MASKS_A_GROUP);
            change_group(eng, rec, group, |group| {
                (group.mask.layers.iter_mut())
                    .find(|l| l.source.id() == dragged)
                    .expect("the dragged layer")
                    .density = at
            });
        }
    }
}

fn dispatches_of_each_frame(
    drag: &MeasuredDrag,
    view: &OpenView,
) -> [u32; FRAMES_UNTIL_A_DRAG_IS_STEADY] {
    let steps =
        std::array::from_fn(|frame| (frame + 1) as f32 / FRAMES_UNTIL_A_DRAG_IS_STEADY as f32);
    dispatches_of_frames_at(drag, view, steps)
}

struct OpenView {
    view: &'static DragView,
    eng: Engine,
    photo: Photo,
}

impl OpenView {
    fn new(view: &'static DragView) -> Self {
        let eng = engine();
        eng.set_cache_budget(view.cache_total);
        eng.set_preferred_tile(view.preferred_tile);
        let source = rgb_source("measured-drag", view.photo, |x, y| {
            scene(x / 15, y / 15).map(|v| v + ((x * 7 + y * 13) % 5) as f32 * 0.01)
        });
        let photo = add_photo(&eng, source);
        Self { view, eng, photo }
    }
}

fn dispatches_of_frames_at<const FRAMES: usize>(
    drag: &MeasuredDrag,
    OpenView { view, eng, photo }: &OpenView,
    steps: [f32; FRAMES],
) -> [u32; FRAMES] {
    let mut rec = photo.rec.clone();
    eng.clear_caches();
    let id = (drag.build)(eng, &mut rec);
    steps.map(|at| {
        apply_step(eng, &mut rec, id, &drag.step, at);
        let of_the_overlay = match drag.shows {
            Shows::ThePhoto => 0,
            Shows::TheOverlayThenThePhoto => {
                let group = group_masked_by(&rec, id).expect(A_LAYER_MASKS_A_GROUP);
                dispatches_of_a_live_frame(eng, &rec, view.overlay_request, id, Coverage(group))
            }
        };
        of_the_overlay + dispatches_of_a_live_frame(eng, &rec, view.request, id, Working)
    })
}

fn in_every_view_at_once(measure: impl Fn(usize, &OpenView) -> Vec<String> + Sync) -> Vec<String> {
    std::thread::scope(|threads| {
        let measuring: Vec<_> = (DRAG_VIEWS.iter().enumerate())
            .map(|(at, view)| {
                threads.spawn({
                    let measure = &measure;
                    move || measure(at, &OpenView::new(view))
                })
            })
            .collect();
        (measuring.into_iter())
            .flat_map(|thread| thread.join().expect("a measured drag renders"))
            .collect()
    })
}

#[test]
fn a_steady_drag_reruns_only_the_dispatches_its_param_reaches() {
    let slower_than_expected = in_every_view_at_once(|at, open| {
        let mut slower = Vec::new();
        for drag in &MEASURED_DRAGS {
            let frames = dispatches_of_each_frame(drag, open);
            let expected = drag.steady_dispatches_in_each_view[at];
            let measured = format!("{}, {}: {frames:?}", drag.what, open.view.name);
            println!("{measured}");
            if frames[FRAMES_UNTIL_A_DRAG_IS_STEADY - 1] > expected {
                slower.push(format!("{measured}, expected {expected}"));
            }
        }
        slower
    });
    assert!(slower_than_expected.is_empty(), "{slower_than_expected:#?}");
}

const FRAMES_OF_A_SWEEP: usize = 20;

struct Sweep {
    of: MeasuredDrag,
    dispatches_of_the_whole_sweep_in_each_view: [u32; DRAG_VIEWS.len()],
}

fn sweeps_that_change_a_reach() -> [Sweep; 3] {
    let sweep = |what, build, step, dispatches| Sweep {
        of: MeasuredDrag {
            what,
            build,
            step: Step::Param(step),
            shows: Shows::ThePhoto,
            steady_dispatches_in_each_view: [0; DRAG_VIEWS.len()],
        },
        dispatches_of_the_whole_sweep_in_each_view: dispatches,
    };
    [
        sweep(
            "Feather radius from 0 to 60",
            |eng, rec| noise_reduction_and_tone_under_a_feathered_layer(eng, rec)[1],
            |p, at| p.set("radius", 60.0 * at),
            [138, 493, 848],
        ),
        sweep(
            "Subject Feather from 0 to 50",
            |eng, rec| tones_under_a_subject_and_a_brush(eng, rec)[2],
            |p, at| p.set("feather", 50.0 * at),
            [593, 1538, 632],
        ),
        sweep(
            "Blur Radius from 0 to 60",
            |eng, rec| {
                let under = noise_reduction(eng, rec);
                on_the_stack(eng, rec, under);
                let blur = inst(eng, rec, "bitmvk.blur", |p| p.set("radius", 5.0f32));
                on_the_stack(eng, rec, StackEntry::Tool(blur))
            },
            |p, at| p.set("radius", 60.0 * at),
            [255, 1213, 1724],
        ),
    ]
}

#[test]
fn a_drag_that_changes_a_reach_keeps_what_the_reach_does_not_change() {
    let steps: [f32; FRAMES_OF_A_SWEEP] =
        std::array::from_fn(|frame| (frame + 1) as f32 / FRAMES_OF_A_SWEEP as f32);
    let slower_than_expected = in_every_view_at_once(|at, open| {
        let mut slower = Vec::new();
        for sweep in sweeps_that_change_a_reach() {
            let frames = dispatches_of_frames_at(&sweep.of, open, steps);
            let of_the_whole_sweep: u32 = frames.iter().sum();
            let expected = sweep.dispatches_of_the_whole_sweep_in_each_view[at];
            let measured = format!(
                "{}, {}: {of_the_whole_sweep} {frames:?}",
                sweep.of.what, open.view.name
            );
            println!("SWEEP {measured}");
            if of_the_whole_sweep > expected {
                slower.push(format!("{measured}, expected {expected}"));
            }
        }
        slower
    });
    assert!(slower_than_expected.is_empty(), "{slower_than_expected:#?}");
}

#[test]
fn a_dragged_reach_splits_a_render_into_the_same_tiles_as_a_settled_one() {
    const LARGEST_TILE: u32 = 128;
    let eng = engine_whose_renders_repeat_bit_for_bit();
    eng.set_preferred_tile(TILE_SMALLER_THAN_THE_PHOTO);
    eng.set_max_tile(LARGEST_TILE);
    let mut rec = add_photo(
        &eng,
        rgb_source("tiles-of-a-drag", LARGER_THAN_A_TILE, scene),
    );
    let blur = inst(&eng, &mut rec, "bitmvk.blur", |_| {});
    let dragged = on_the_stack(&eng, &mut rec, StackEntry::Tool(blur));
    let tiles_run_by = |render: &mut dyn FnMut()| {
        let before = eng.debug_stats().tiles_run;
        render();
        eng.debug_stats().tiles_run - before
    };
    let mut tile_counts = std::collections::BTreeSet::new();
    for radius in 0..12 {
        apply_step(
            &eng,
            &mut rec,
            dragged,
            &Step::Param(|p, at| p.set("radius", at)),
            radius as f32,
        );
        let (mut settled, mut live) = (Vec::new(), Vec::new());
        let tiles = tiles_run_by(&mut || settled = settled_frame(&eng, &rec, FULL));
        let live_tiles = tiles_run_by(&mut || live = dragged_frame(&eng, &rec, FULL, dragged));
        assert_eq!(live_tiles, tiles, "radius {radius}");
        assert!(live == settled, "radius {radius}: a dragged frame differs");
        tile_counts.insert(tiles);
    }
    assert!(
        tile_counts.len() > 1,
        "the reach changes the tiles: {tile_counts:?}"
    );
}

#[test]
fn dragging_a_mask_layer_keeps_only_its_newest_mask() {
    const FRAMES: usize = 8;
    let eng = engine();
    eng.set_preferred_tile(TILE_SMALLER_THAN_THE_PHOTO);
    let source = rgb_source("newest-mask-of-a-drag", LARGER_THAN_A_TILE, scene);
    let mut rec = add_photo(&eng, source);
    let dragged = a_radial_over_a_subject(&eng, &mut rec);
    let move_center = Step::Param(|p, at| p.set("center", Pt::new(0.3 + 0.2 * at, 0.3)));
    let held_after_each_frame: [u64; FRAMES] = std::array::from_fn(|frame| {
        apply_step(
            &eng,
            &mut rec,
            dragged,
            &move_center,
            frame as f32 / FRAMES as f32,
        );
        dispatches_of_a_live_frame(&eng, &rec, FULL, dragged, Working);
        eng.debug_stats().mask_layer_bytes
    });
    println!("HELD {held_after_each_frame:?}");
    assert!(held_after_each_frame[0] > 0);
    assert_eq!(held_after_each_frame, [held_after_each_frame[0]; FRAMES]);
}
