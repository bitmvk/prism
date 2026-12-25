use crate::geometry::{Aspect, CoveredShare, ImageSize, UnroundedSize, UvRect};
use prism_core::tool::Caller;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use std::time::Instant;

use prism_core::engine::{HDR_DISPLAY_FORMAT, display_texture, display_texture_in};
use prism_core::{EditRecord, GpuContext, OutputMap, Size};
use rune::compose::{Compositor, DeviceKey, Frame};
use rune::render::{CLIP_WGSL, EffectSite};
use rune::{El, ImageFilter};
use wgpu::util::DeviceExt;

use crate::desktop::scopes::ClipMarks;
use crate::stage::crop_view;
use crate::state::State;

#[derive(Clone, Default)]
pub(crate) struct GpuImage(Option<Arc<Shown>>);

struct Shown {
    mark: u32,
    tex: wgpu::Texture,
    gpu: GpuContext,
    placed: Option<Arc<EditRecord>>,
    covers: CoveredShare,
}

const RUNE_NO_MARK: u32 = 0;
static NEXT_MARK: AtomicU32 = AtomicU32::new(RUNE_NO_MARK + 1);

const SITE_DATA_NEAREST: usize = 0;
const SITE_DATA_FIT: usize = 1;
const SITE_DATA_MARK_SHADOWS: usize = 2;
const SITE_DATA_MARK_HIGHLIGHTS: usize = 3;
const SPARE_UNIFORM_BUFFERS_KEPT: usize = 16;
const SPARE_MESHES_KEPT: usize = 4;

fn every_level_of_a_crop_is_a_crop_of_that_level(
    whole: &wgpu::Texture,
    [x0, y0, x1, y1]: [u32; 4],
    crop_levels: u32,
) -> bool {
    let texels_under_one_of_the_coarsest_level = 1u32 << (crop_levels - 1);
    crop_levels <= whole.mip_level_count()
        && [x0, y0, x1, y1, whole.width(), whole.height()]
            .iter()
            .all(|edge| edge.is_multiple_of(texels_under_one_of_the_coarsest_level))
}

fn copy_level_from(
    enc: &mut wgpu::CommandEncoder,
    whole: &wgpu::Texture,
    [x, y]: [u32; 2],
    crop: &wgpu::Texture,
    level: u32,
) {
    enc.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            mip_level: level,
            origin: wgpu::Origin3d {
                x: x >> level,
                y: y >> level,
                z: 0,
            },
            ..whole.as_image_copy()
        },
        wgpu::TexelCopyTextureInfo {
            mip_level: level,
            ..crop.as_image_copy()
        },
        wgpu::Extent3d {
            width: crop.width() >> level,
            height: crop.height() >> level,
            depth_or_array_layers: 1,
        },
    );
}

impl GpuImage {
    pub(crate) fn new() -> Self {
        Self(None)
    }

    pub(crate) fn of(
        gpu: &GpuContext,
        tex: wgpu::Texture,
        placed: Option<Arc<EditRecord>>,
        covers: CoveredShare,
    ) -> Self {
        Self(Some(Arc::new(Shown {
            mark: NEXT_MARK.fetch_add(1, Ordering::Relaxed),
            tex,
            gpu: gpu.clone(),
            placed,
            covers,
        })))
    }

    pub(crate) fn of_a_whole_frame(
        gpu: &GpuContext,
        tex: wgpu::Texture,
        placed: Option<Arc<EditRecord>>,
        frame: UnroundedSize,
    ) -> Self {
        let pixels = ImageSize::new(tex.width(), tex.height());
        Self::of(
            gpu,
            tex,
            placed,
            CoveredShare::by_whole_pixels(pixels, frame),
        )
    }

    pub(crate) fn aspect_of_its_frame(&self) -> Option<Aspect> {
        let shown = self.0.as_ref()?;
        let pixels = ImageSize::new(shown.tex.width(), shown.tex.height());
        Some(shown.covers.aspect_of_the_place_covered_by(pixels))
    }

    pub(crate) fn placed(&self) -> Option<Arc<EditRecord>> {
        self.0.as_ref()?.placed.clone()
    }

    pub(crate) fn upload(eng: &prism_core::Engine, w: u32, h: u32, rgba: &[u8]) -> Self {
        if w == 0 || h == 0 {
            return Self::new();
        }
        let gpu = eng.gpu();
        let tex = display_texture(gpu, Size::new(w, h));
        let row_bytes = w * prism_core::gpu::texel_bytes(tex.format());
        if rgba.len() != row_bytes as usize * h as usize {
            return Self::new();
        }
        gpu.queue.write_texture(
            tex.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
            tex.size(),
        );
        eng.fill_display_mips(&tex);
        Self::of(gpu, tex, None, CoveredShare::ALL)
    }

    pub(crate) fn crop(
        &self,
        eng: &prism_core::Engine,
        rect: [u32; 4],
        placed: Option<Arc<EditRecord>>,
    ) -> Self {
        self.crop_all(eng, &[(rect, CoveredShare::ALL)], placed)
            .pop()
            .unwrap_or_default()
    }

    pub(crate) fn crop_all(
        &self,
        eng: &prism_core::Engine,
        crops: &[([u32; 4], CoveredShare)],
        placed: Option<Arc<EditRecord>>,
    ) -> Vec<Self> {
        let Some(s) = &self.0 else {
            return crops.iter().map(|_| Self::new()).collect();
        };
        let mut enc = s.gpu.device.create_command_encoder(&Default::default());
        let textures: Vec<Option<(wgpu::Texture, bool)>> = crops
            .iter()
            .map(|&(rect, _)| {
                let [x0, y0, x1, y1] = rect;
                let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
                if w == 0 || h == 0 || x1 > s.tex.width() || y1 > s.tex.height() {
                    return None;
                }
                let tex = display_texture_in(&s.gpu, Size::new(w, h), s.tex.format());
                let levels = tex.mip_level_count();
                let mips_are_copied =
                    every_level_of_a_crop_is_a_crop_of_that_level(&s.tex, rect, levels);
                let levels_copied = if mips_are_copied { levels } else { 1 };
                for level in 0..levels_copied {
                    copy_level_from(&mut enc, &s.tex, [x0, y0], &tex, level);
                }
                Some((tex, mips_are_copied))
            })
            .collect();
        crate::test_seam::note(crate::test_seam::Seen::CropsSubmitted);
        s.gpu.queue.submit([enc.finish()]);
        textures
            .into_iter()
            .zip(crops)
            .map(|(texture, &(_, covers))| match texture {
                Some((tex, mips_are_copied)) => {
                    if !mips_are_copied {
                        eng.fill_display_mips(&tex);
                    }
                    Self::of(&s.gpu, tex, placed.clone(), covers)
                }
                None => Self::new(),
            })
            .collect()
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.0
            .as_ref()
            .map_or((0, 0), |s| (s.tex.width(), s.tex.height()))
    }

    pub(crate) fn texel_bytes(&self) -> u32 {
        (self.0.as_ref()).map_or(0, |s| prism_core::gpu::texel_bytes(s.tex.format()))
    }

    pub(crate) fn holds_hdr(&self) -> bool {
        (self.0.as_ref()).is_some_and(|s| s.tex.format() == HDR_DISPLAY_FORMAT)
    }

    pub(crate) fn mark(&self) -> Option<u32> {
        self.0.as_ref().map(|s| s.mark)
    }

    #[cfg(test)]
    pub(crate) fn with_rgba<R>(&self, f: impl FnOnce(u32, u32, &[u8]) -> R) -> Option<R> {
        let (w, h, rgba) = self.to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())?;
        Some(f(w, h, &rgba))
    }

    #[cfg(test)]
    pub(crate) fn brightest_light(&self) -> f32 {
        assert!(self.holds_hdr(), "codes hold no light past white");
        let s = self.0.as_ref().expect("a picture");
        let texels = prism_core::gpu::read_texture_raw(&s.gpu, &s.tex).expect("it reads back");
        (texels.as_chunks::<2>().0.iter())
            .map(|&bits| half::f16::from_le_bytes(bits).to_f32())
            .fold(0.0, f32::max)
    }

    pub(crate) fn sampled_every(&self, eng: &prism_core::Engine, stride: u32) -> Option<Self> {
        let s = self.0.as_ref()?;
        Some(Self::of(
            &s.gpu,
            eng.display_sampled_every(&s.tex, stride),
            None,
            s.covers,
        ))
    }

    pub(crate) fn to_rgba(
        &self,
        _: &crate::readback::OffTheUiThread,
    ) -> Option<(u32, u32, Vec<u8>)> {
        assert!(
            !self.holds_hdr(),
            "HDR light is sampled into codes before it is read back"
        );
        let s = self.0.as_ref()?;
        crate::test_seam::note(crate::test_seam::Seen::ReadBack {
            width: s.tex.width(),
            height: s.tex.height(),
        });
        let rgba = prism_core::gpu::read_texture_raw(&s.gpu, &s.tex).ok()?;
        Some((s.tex.width(), s.tex.height(), rgba))
    }

    pub(crate) fn paint_its_part_of(&self, whole_photo: El, filter: ImageFilter) -> El {
        self.slot(whole_photo, matches!(filter, ImageFilter::Nearest), false)
    }

    pub(crate) fn paint_fit(&self, e: El) -> El {
        self.slot(e, false, true)
    }

    pub(crate) fn paint_over(&self, e: El) -> El {
        self.slot(e, false, false)
    }

    pub(crate) fn paint_clip_marks(&self, e: El, marks: ClipMarks) -> El {
        let Some(mark) = self.mark() else {
            return e;
        };
        let mut data = [0.0; 4];
        data[SITE_DATA_NEAREST] = flag(true);
        data[SITE_DATA_MARK_SHADOWS] = flag(marks.shadows);
        data[SITE_DATA_MARK_HIGHLIGHTS] = flag(marks.highlights);
        e.effect(mark).effect_data(data)
    }

    fn slot(&self, e: El, nearest: bool, fit: bool) -> El {
        let Some(mark) = self.mark() else {
            return e;
        };
        let mut data = [0.0; 4];
        data[SITE_DATA_NEAREST] = flag(nearest);
        data[SITE_DATA_FIT] = flag(fit);
        e.effect(mark).effect_data(data)
    }
}

fn flag(b: bool) -> f32 {
    if b { 1.0 } else { 0.0 }
}

fn site_marks_clipping(data: &[f32; 4]) -> bool {
    data[SITE_DATA_MARK_SHADOWS] > 0.5 || data[SITE_DATA_MARK_HIGHLIGHTS] > 0.5
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Texels {
    SrgbCodes,
    LightUpTo(prism_core::TimesSdrWhite),
}

impl Shown {
    fn texels(&self) -> Texels {
        if self.tex.format() != HDR_DISPLAY_FORMAT {
            return Texels::SrgbCodes;
        }
        let drawn_for = self.placed.as_ref().and_then(|rec| rec.output().hdr_peak());
        Texels::LightUpTo(drawn_for.expect("an HDR picture knows the peak it was drawn for"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drawn {
    Opaque,
    OverWhatIsBelow,
}

pub(crate) struct ShownImage<'s> {
    tex: wgpu::Texture,
    texels: Texels,
    covers: CoveredShare,
    uv: crate::geometry::UvRect,
    warp: Option<Arc<Warp>>,
    arrival: Option<&'s crate::tiles::Arrival>,
    fills: bool,
    drawn: Drawn,
}

const FADE: Duration = Duration::from_millis(150);

impl ShownImage<'_> {
    #[cfg(test)]
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.tex.width(), self.tex.height())
    }

    pub(crate) fn aspect_of_its_place(&self) -> Aspect {
        let pixels = ImageSize::new(self.tex.width(), self.tex.height());
        self.covers.aspect_of_the_place_covered_by(pixels)
    }

    pub(crate) fn place_in_device_px(&self, site: [f32; 4], fit: bool) -> [f32; 4] {
        if fit {
            self.aspect_of_its_place().fitted_in_device_px(site)
        } else {
            self.uv.part_of_device_px(site)
        }
    }
}

pub(crate) struct FrameFacts<'s> {
    fit_fills_the_crop_view: bool,
    overlays: [Option<&'s GpuImage>; 2],
}

impl<'s> FrameFacts<'s> {
    pub(crate) fn of(s: &'s State) -> Self {
        Self {
            fit_fills_the_crop_view: s.session.shown.fit.crop_view() == crop_view(s),
            overlays: [
                crate::masks::overlay_shown(s),
                crate::color_pick::area_shown(s),
            ],
        }
    }
}

pub(crate) fn shown_image<'s>(
    s: &'s State,
    frame: &FrameFacts,
    mark: u32,
) -> Option<ShownImage<'s>> {
    let fills = frame.fit_fills_the_crop_view;
    let shown = |img: &GpuImage,
                 uv: crate::geometry::UvRect,
                 arrival: Option<&'s crate::tiles::Arrival>,
                 warps: bool,
                 drawn: Drawn| {
        let sh = img.0.as_ref().filter(|sh| sh.mark == mark)?;
        Some(ShownImage {
            tex: sh.tex.clone(),
            texels: sh.texels(),
            covers: sh.covers,
            uv,
            warp: sh
                .placed
                .as_ref()
                .filter(|_| warps)
                .and_then(|r| s.warp_for(r)),
            arrival,
            fills,
            drawn,
        })
    };
    let whole = UvRect::WHOLE;
    let overlay = || {
        (frame.overlays.iter().flatten())
            .find_map(|o| shown(o, whole, None, false, Drawn::OverWhatIsBelow))
    };
    let preview = || shown(&s.preview, whole, None, true, Drawn::Opaque);
    let original = || {
        s.session
            .original
            .fit()
            .and_then(|o| shown(&o.pixels, whole, None, o.without.is_some(), Drawn::Opaque))
    };
    let tile = || {
        let tile = s.session.rendered.tiles.showing(mark)?;
        shown(
            &tile.pixels,
            tile.uv,
            Some(&tile.arrival),
            true,
            Drawn::Opaque,
        )
    };
    let early = || shown(s.picture_on_stage()?, whole, None, false, Drawn::Opaque);
    overlay()
        .or_else(preview)
        .or_else(original)
        .or_else(tile)
        .or_else(early)
}

#[cfg(test)]
pub(crate) fn drawn_over_what_is_below(s: &State, img: &GpuImage) -> bool {
    img.mark()
        .and_then(|mark| shown_image(s, &FrameFacts::of(s), mark))
        .is_some_and(|i| i.drawn == Drawn::OverWhatIsBelow && i.warp.is_none())
}

#[cfg(test)]
pub(crate) fn preview_warp(s: &State) -> Option<Arc<Warp>> {
    s.preview
        .0
        .as_ref()?
        .placed
        .as_ref()
        .and_then(|r| s.warp_for(r))
}

#[cfg(test)]
pub(crate) fn preview_fills(s: &State) -> bool {
    s.preview
        .mark()
        .and_then(|mark| shown_image(s, &FrameFacts::of(s), mark))
        .is_some_and(|i| i.fills)
}

#[cfg(test)]
pub(crate) fn preview_paints_white_beyond_its_frame(s: &State) -> bool {
    s.preview
        .mark()
        .and_then(|mark| shown_image(s, &FrameFacts::of(s), mark))
        .is_some_and(|i| {
            i.fills
                && i.warp
                    .as_ref()
                    .is_some_and(|w| w.paints_white_beyond_its_frame())
        })
}

#[cfg(test)]
pub(crate) fn original_fit_warped(s: &State) -> bool {
    let Some(o) = s.session.original.fit() else {
        return false;
    };
    o.pixels
        .mark()
        .and_then(|mark| shown_image(s, &FrameFacts::of(s), mark))
        .is_some_and(|i| i.warp.is_some())
}

pub(crate) const WARP_CELLS: usize = 24;

const SOURCE_EDGE_SAMPLES: usize = WARP_CELLS;

const FRAME_EDGE_SLACK: f32 = 1e-3;

fn frame_holds_the_whole_source(eng: &prism_core::Engine, placed: &EditRecord) -> bool {
    let registry = eng.registry();
    let geometry: Vec<_> = placed
        .stack()
        .iter()
        .filter_map(|e| match e {
            prism_core::StackEntry::Tool(i) => registry
                .tool(i.tool())
                .filter(|def| def.is_geometry())
                .map(|def| (i.id(), def.clone())),
            _ => None,
        })
        .collect();
    let mut source = placed.clone();
    let reset = source.edit(registry, |rec| {
        geometry.iter().all(|(id, def)| {
            rec.find_mut(*id)
                .is_some_and(|i| i.set_params(def, def.default_params()).is_ok())
        })
    });
    let Some(map) = reset
        .then(|| {
            eng.output_map(Caller::Gesture, placed, &source)
                .ok()
                .flatten()
        })
        .flatten()
    else {
        return false;
    };
    if map.is_identity() {
        return true;
    }
    let n = SOURCE_EDGE_SAMPLES;
    let inside =
        |v: f32| v.is_finite() && (-FRAME_EDGE_SLACK..=1.0 + FRAME_EDGE_SLACK).contains(&v);
    (0..=n)
        .map(|k| k as f32 / n as f32)
        .flat_map(|t| [[t, 0.0], [t, 1.0], [0.0, t], [1.0, t]])
        .all(|uv| {
            map.to_from(Caller::Gesture, uv)
                .is_ok_and(|q| inside(q[0]) && inside(q[1]))
        })
}

pub(crate) struct Warp {
    aspect: crate::geometry::Aspect,
    from: Vec<[f32; 2]>,
    beyond_its_frame_is_beyond_the_source: bool,
}

impl Warp {
    pub(crate) fn new(map: &OutputMap) -> Option<Self> {
        if map.is_identity() {
            return None;
        }
        let n = WARP_CELLS;
        let from = (0..=n)
            .flat_map(|j| (0..=n).map(move |i| [i as f32 / n as f32, j as f32 / n as f32]))
            .map(|uv| map.to_from(Caller::Gesture, uv))
            .collect::<Result<_, _>>()
            .ok()?;
        Some(Self {
            aspect: crate::geometry::Aspect::of_ratio(map.to_aspect()),
            from,
            beyond_its_frame_is_beyond_the_source: false,
        })
    }

    pub(crate) fn whose_frame_holds_the_whole_source(self, holds: bool) -> Self {
        Self {
            beyond_its_frame_is_beyond_the_source: holds,
            ..self
        }
    }

    pub(crate) fn paints_white_beyond_its_frame(&self) -> bool {
        self.beyond_its_frame_is_beyond_the_source
    }

    pub(crate) fn samples_beyond_its_frame(&self) -> bool {
        let inside =
            |v: f32| v.is_finite() && (-FRAME_EDGE_SLACK..=1.0 + FRAME_EDGE_SLACK).contains(&v);
        self.from.iter().any(|q| !inside(q[0]) || !inside(q[1]))
    }

    #[cfg(test)]
    pub(crate) fn point(&self, i: usize, j: usize) -> [f32; 2] {
        self.from[j * (WARP_CELLS + 1) + i]
    }

    pub(crate) fn mesh_in_its_frame(
        &self,
        uv: crate::geometry::UvRect,
        fill: bool,
    ) -> Vec<[f32; 4]> {
        let n = WARP_CELLS;
        let at = |i: usize, j: usize| {
            let mut q = self.from[j * (n + 1) + i];
            if fill && !(q[0].is_finite() && q[1].is_finite()) {
                q = [-1e6, -1e6];
            }
            let (gx, gy) = (i as f32 / n as f32, j as f32 / n as f32);
            [gx, gy, q[0], q[1]]
        };
        let mut out = Vec::new();
        for j in 0..n {
            for i in 0..n {
                let c = [at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)];
                let (lo, hi) = c
                    .iter()
                    .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), v| {
                        (
                            [lo[0].min(v[2]), lo[1].min(v[3])],
                            [hi[0].max(v[2]), hi[1].max(v[3])],
                        )
                    });
                let misses = hi[0] < uv.u0 || lo[0] > uv.u1 || hi[1] < uv.v0 || lo[1] > uv.v1;
                if (misses && !fill) || c.iter().any(|v| !v[2].is_finite() || !v[3].is_finite()) {
                    continue;
                }
                out.extend([c[0], c[1], c[2], c[1], c[3], c[2]]);
            }
        }
        out
    }
}

const SHADER: &str = "
struct U {
    rect: vec4f,
    clip: vec4f,
    fade: vec4<u32>,
    frame: vec4f,
    srgb_blend: f32,
    nearest: f32,
    fade_in_opacity: f32,
    paint_white_outside_its_place: f32,
    place_xywh_in_image_frame: vec4f,
    clip_marks: vec2f,
    share_of_its_place_the_image_covers: vec2f,
    brightest_light_or_zero_for_srgb_codes: f32,
}
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var img: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var nearest_sampler: sampler;
@group(0) @binding(4) var img_decoded: texture_2d<f32>;
const HIGHLIGHT_MARK: vec4f = vec4f(1.0, 40.0 / 255.0, 40.0 / 255.0, 220.0 / 255.0);
const SHADOW_MARK: vec4f = vec4f(40.0 / 255.0, 110.0 / 255.0, 1.0, 220.0 / 255.0);
const FINEST_MIP_LEVEL: f32 = 0.0;
const ONE_TEXEL_PER_PIXEL: f32 = 1.0;
struct V { @builtin(position) pos: vec4f, @location(0) q: vec2f }
fn clip_pos(p: vec2f) -> vec4f {
    let l = (p - u.frame.xy) / u.frame.zw;
    return vec4f(l.x * 2.0 - 1.0, 1.0 - l.y * 2.0, 0.0, 1.0);
}
@vertex fn vs(@builtin(vertex_index) vi: u32) -> V {
    let c = vec2f(f32(vi & 1u), f32(vi >> 1u));
    let place = u.place_xywh_in_image_frame;
    return V(clip_pos(u.rect.xy + c * u.rect.zw), place.xy + c * place.zw);
}
@vertex fn vs_mesh(@location(0) p: vec2f, @location(1) q: vec2f) -> V {
    return V(clip_pos(u.rect.xy + p * u.rect.zw), q);
}
fn in_its_place(v: V) -> vec2f {
    let place = u.place_xywh_in_image_frame;
    return (v.q - place.xy) / place.zw;
}
fn srgb_decode(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn srgb_code(light: vec3f) -> vec3f {
    let lit = max(light, vec3f(0.0));
    return select(1.055 * pow(lit, vec3f(1.0 / 2.4)) - 0.055, lit * 12.92, lit <= vec3f(0.0031308));
}
fn texels_hold_light() -> bool {
    return u.brightest_light_or_zero_for_srgb_codes > 0.0;
}
@fragment fn fs(v: V) -> @location(0) vec4f {
    let at = in_its_place(v);
    let uv = at / u.share_of_its_place_the_image_covers;
    let pixel_in_uv = fwidth(uv);
    let a = clip_alpha(v.pos.xy + u.frame.xy, u.clip, u.fade);
    if (any(at < vec2f(0.0)) || any(at > vec2f(1.0))) {
        if (u.paint_white_outside_its_place < 0.5) {
            discard;
        }
        let o = a * u.fade_in_opacity;
        return vec4f(o, o, o, o);
    }
    var rgb: vec3f;
    if (texels_hold_light()) {
        let light = sampled(img, uv, pixel_in_uv);
        rgb = select(light, srgb_code(light), u.srgb_blend > 0.5);
    } else if (u.srgb_blend > 0.5) {
        rgb = sampled(img, uv, pixel_in_uv);
    } else {
        rgb = sampled(img_decoded, uv, pixel_in_uv);
    }
    let o = a * u.fade_in_opacity;
    return vec4f(rgb * o, o);
}
fn mip_level_that_covers(pixel_in_uv: vec2f) -> f32 {
    let texels = pixel_in_uv * vec2f(textureDimensions(img));
    return log2(max(max(texels.x, texels.y), ONE_TEXEL_PER_PIXEL));
}
fn sampled(t: texture_2d<f32>, uv: vec2f, pixel_in_uv: vec2f) -> vec3f {
    if (u.nearest > 0.5) {
        return textureSampleLevel(t, nearest_sampler, uv, FINEST_MIP_LEVEL).rgb;
    }
    return textureSampleLevel(t, linear_sampler, uv, mip_level_that_covers(pixel_in_uv)).rgb;
}
@fragment fn fs_clip_marks(v: V) -> @location(0) vec4f {
    let uv = in_its_place(v) / u.share_of_its_place_the_image_covers;
    let size = vec2i(textureDimensions(img));
    let p = clamp(vec2i(floor(uv * vec2f(size))), vec2i(0), size - 1);
    var shadow_code = textureLoad(img, p, 0).rgb;
    var highlight_code = shadow_code;
    if (texels_hold_light()) {
        highlight_code = srgb_code(shadow_code / u.brightest_light_or_zero_for_srgb_codes);
        shadow_code = srgb_code(shadow_code);
    }
    var mark: vec4f;
    if (u.clip_marks.y > 0.5 && any(round(highlight_code * 255.0) >= vec3f(255.0))) {
        mark = HIGHLIGHT_MARK;
    } else if (u.clip_marks.x > 0.5 && any(round(shadow_code * 255.0) <= vec3f(0.0))) {
        mark = SHADOW_MARK;
    } else {
        discard;
    }
    let o = clip_alpha(v.pos.xy + u.frame.xy, u.clip, u.fade) * u.fade_in_opacity * mark.a;
    return vec4f(select(srgb_decode(mark.rgb), mark.rgb, u.srgb_blend > 0.5) * o, o);
}
fn straight_in_blend_space(uv: vec2f, level: f32) -> vec4f {
    if (u.srgb_blend > 0.5) {
        return textureSampleLevel(img, linear_sampler, uv, level);
    }
    return textureSampleLevel(img_decoded, linear_sampler, uv, level);
}
@fragment fn fs_over(v: V) -> @location(0) vec4f {
    let uv = in_its_place(v) / u.share_of_its_place_the_image_covers;
    let c = straight_in_blend_space(uv, mip_level_that_covers(fwidth(uv)));
    let o = clip_alpha(v.pos.xy + u.frame.xy, u.clip, u.fade) * u.fade_in_opacity;
    return vec4f(c.rgb * c.a, c.a) * o;
}
";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    rect: [f32; 4],
    clip: [f32; 4],
    fade: [u32; 4],
    frame: [f32; 4],
    srgb_blend: f32,
    nearest: f32,
    fade_in_opacity: f32,
    paint_white_outside_its_place: f32,
    place_xywh_in_image_frame: [f32; 4],
    clip_marks: [f32; 2],
    share_of_its_place_the_image_covers: [f32; 2],
    brightest_light_or_zero_for_srgb_codes: f32,
    padding_to_the_uniform_alignment: [f32; 3],
}

const UNIFORM_BYTES: u64 = std::mem::size_of::<Uniforms>() as u64;

#[derive(Default)]
pub(crate) struct PhotoCompositor {
    key: Option<DeviceKey>,
    gpu: Option<Gpu>,
    shared: Option<GpuContext>,
    fading_until: Option<Instant>,
}

fn fade_in_opacity(since: Option<Instant>, now: Instant) -> f32 {
    since.map_or(1.0, |t| {
        (now.duration_since(t).as_secs_f32() / FADE.as_secs_f32()).min(1.0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DrawSite {
    mark: u32,
    nth_in_the_frame: u32,
}

struct Gpu {
    layout: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    nearest_sampler: wgpu::Sampler,
    pipelines: Vec<(wgpu::TextureFormat, Pipelines)>,
    slots: HashMap<DrawSite, Slot>,
    drawn_this_frame: HashSet<DrawSite>,
    spare_uniforms: Vec<wgpu::Buffer>,
    spare_meshes: Vec<SlotMesh>,
    pipelines_on_disk: Option<wgpu::PipelineCache>,
    compiled_pipelines_not_yet_on_disk: bool,
}

struct Pipelines {
    quad: wgpu::RenderPipeline,
    warped: wgpu::RenderPipeline,
    over: wgpu::RenderPipeline,
    clip_marks: wgpu::RenderPipeline,
}

struct Slot {
    uniforms: wgpu::Buffer,
    written: Option<Uniforms>,
    group: wgpu::BindGroup,
    mesh: Option<SlotMesh>,
}

impl Slot {
    fn holds(&self, uniforms: &Uniforms) -> bool {
        self.written
            .is_some_and(|written| bytemuck::bytes_of(&written) == bytemuck::bytes_of(uniforms))
    }
}

struct SlotMesh {
    warp: Arc<Warp>,
    uv: crate::geometry::UvRect,
    fill: bool,
    vertices: wgpu::Buffer,
    count: u32,
}

impl SlotMesh {
    fn is_of(&self, warp: &Arc<Warp>, uv: UvRect, fill: bool) -> bool {
        Arc::ptr_eq(&self.warp, warp) && self.uv == uv && self.fill == fill
    }
}

impl Gpu {
    fn new(device: &wgpu::Device, pipelines_on_disk: Option<wgpu::PipelineCache>) -> Self {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    3,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    4,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
            ],
        });
        let sampler = |label, filter, mipmap_filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter,
                ..Default::default()
            })
        };
        Self {
            layout,
            linear_sampler: sampler(
                "photo linear",
                wgpu::FilterMode::Linear,
                wgpu::MipmapFilterMode::Linear,
            ),
            nearest_sampler: sampler(
                "photo nearest",
                wgpu::FilterMode::Nearest,
                wgpu::MipmapFilterMode::Nearest,
            ),
            pipelines: Vec::new(),
            slots: HashMap::new(),
            drawn_this_frame: HashSet::new(),
            spare_uniforms: Vec::new(),
            spare_meshes: Vec::new(),
            pipelines_on_disk,
            compiled_pipelines_not_yet_on_disk: false,
        }
    }

    fn take_whether_pipelines_compiled_are_not_yet_on_disk(&mut self) -> bool {
        std::mem::take(&mut self.compiled_pipelines_not_yet_on_disk)
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> usize {
        if let Some(i) = self.pipelines.iter().position(|(f, _)| *f == format) {
            return i;
        }
        let module = prism_core::gpu::create_shader_module_from_wgsl(
            device,
            &format!("{CLIP_WGSL}\n{SHADER}"),
        );
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
        let mesh_buffer = [Some(wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attrs,
        })];
        let make = |entry: &str,
                    fragment: &str,
                    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                    topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("photo"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: self.pipelines_on_disk.as_ref(),
            })
        };
        let pipe = Pipelines {
            quad: make("vs", "fs", &[], wgpu::PrimitiveTopology::TriangleStrip),
            warped: make(
                "vs_mesh",
                "fs",
                &mesh_buffer,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            over: make("vs", "fs_over", &[], wgpu::PrimitiveTopology::TriangleStrip),
            clip_marks: make(
                "vs",
                "fs_clip_marks",
                &[],
                wgpu::PrimitiveTopology::TriangleStrip,
            ),
        };
        self.pipelines.push((format, pipe));
        self.compiled_pipelines_not_yet_on_disk = self.pipelines_on_disk.is_some();
        self.pipelines.len() - 1
    }

    fn begin_frame(&mut self) {
        self.drawn_this_frame.clear();
    }

    fn end_frame(&mut self) {
        let drawn = &self.drawn_this_frame;
        let retired: Vec<DrawSite> = self
            .slots
            .keys()
            .filter(|site| !drawn.contains(site))
            .copied()
            .collect();
        for site in retired {
            let slot = self.slots.remove(&site).expect("a retired slot was listed");
            if self.spare_uniforms.len() < SPARE_UNIFORM_BUFFERS_KEPT {
                self.spare_uniforms.push(slot.uniforms);
            }
            if let Some(mesh) = slot.mesh {
                self.spare_meshes.push(mesh);
            }
        }
        let extra = self.spare_meshes.len().saturating_sub(SPARE_MESHES_KEPT);
        self.spare_meshes.drain(..extra);
    }

    fn uniform_buffer(&mut self, device: &wgpu::Device) -> wgpu::Buffer {
        self.spare_uniforms.pop().unwrap_or_else(|| {
            crate::test_seam::note(crate::test_seam::Seen::PhotoBufferMade);
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("photo"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
    }

    fn spare_mesh(&mut self, warp: &Arc<Warp>, uv: UvRect, fill: bool) -> Option<SlotMesh> {
        let at = self
            .spare_meshes
            .iter()
            .position(|m| m.is_of(warp, uv, fill))?;
        Some(self.spare_meshes.swap_remove(at))
    }

    fn next_site_of(&mut self, mark: u32) -> DrawSite {
        let mut site = DrawSite {
            mark,
            nth_in_the_frame: 0,
        };
        while !self.drawn_this_frame.insert(site) {
            site.nth_in_the_frame += 1;
        }
        site
    }

    fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        site: &EffectSite<'_>,
        image: &ShownImage,
        opacity: f32,
    ) {
        let tex = &image.tex;
        let drawn_at = self.next_site_of(site.mark);
        if !self.slots.contains_key(&drawn_at) {
            let buffer = self.uniform_buffer(device);
            let view = tex.create_view(&Default::default());
            let decoded = tex.create_view(&wgpu::TextureViewDescriptor {
                format: Some(tex.format().add_srgb_suffix()),
                ..Default::default()
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("photo"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.nearest_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&decoded),
                    },
                ],
            });
            self.slots.insert(
                drawn_at,
                Slot {
                    uniforms: buffer,
                    written: None,
                    group,
                    mesh: None,
                },
            );
        }
        let i = site.instance;
        let fit = site.data[SITE_DATA_FIT] > 0.5;
        let marks_clipping = site_marks_clipping(&site.data);
        let warp = image
            .warp
            .as_ref()
            .filter(|_| !marks_clipping)
            .and_then(|w| {
                let UvRect { u0, v0, u1, v1 } = image.uv;
                let frame = if fit {
                    w.aspect.fitted_in_device_px(i.rect)
                } else if u1 > u0 && v1 > v0 {
                    i.rect
                } else {
                    return None;
                };
                Some((w, frame))
            });
        let fill = fit && image.fills;
        let white_beyond_the_frame =
            fill && warp.is_some_and(|(w, _)| w.paints_white_beyond_its_frame());
        let mesh = warp.map(|(w, frame)| {
            let cached = self.slots[&drawn_at]
                .mesh
                .as_ref()
                .is_some_and(|m| m.is_of(w, image.uv, fill));
            if !cached {
                let mesh = self.spare_mesh(w, image.uv, fill).unwrap_or_else(|| {
                    crate::test_seam::note(crate::test_seam::Seen::PhotoBufferMade);
                    let mesh = w.mesh_in_its_frame(image.uv, fill);
                    SlotMesh {
                        warp: w.clone(),
                        uv: image.uv,
                        fill,
                        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("photo warp"),
                            contents: bytemuck::cast_slice(&mesh),
                            usage: wgpu::BufferUsages::VERTEX,
                        }),
                        count: mesh.len() as u32,
                    }
                });
                let retired = self
                    .slots
                    .get_mut(&drawn_at)
                    .expect("made above")
                    .mesh
                    .replace(mesh);
                self.spare_meshes.extend(retired);
            }
            let m = self.slots[&drawn_at].mesh.as_ref().expect("set above");
            (m.vertices.clone(), m.count, frame)
        });
        let slot = &self.slots[&drawn_at];
        let (rect, place) = match &mesh {
            Some((_, _, frame)) => {
                let UvRect { u0, v0, u1, v1 } = image.uv;
                (*frame, [u0, v0, u1 - u0, v1 - v0])
            }
            None => (image.place_in_device_px(i.rect, fit), [0.0, 0.0, 1.0, 1.0]),
        };
        let uniforms = Uniforms {
            rect,
            clip: i.clip,
            fade: i.fade,
            frame: [
                site.origin[0],
                site.origin[1],
                site.size[0] as f32,
                site.size[1] as f32,
            ],
            srgb_blend: flag(site.srgb_blend),
            nearest: site.data[SITE_DATA_NEAREST],
            fade_in_opacity: opacity,
            paint_white_outside_its_place: flag(white_beyond_the_frame),
            place_xywh_in_image_frame: place,
            clip_marks: [
                site.data[SITE_DATA_MARK_SHADOWS],
                site.data[SITE_DATA_MARK_HIGHLIGHTS],
            ],
            share_of_its_place_the_image_covers: [image.covers.of_width, image.covers.of_height],
            brightest_light_or_zero_for_srgb_codes: match image.texels {
                Texels::SrgbCodes => 0.0,
                Texels::LightUpTo(peak) => peak.get(),
            },
            padding_to_the_uniform_alignment: [0.0; 3],
        };
        if !slot.holds(&uniforms) {
            crate::test_seam::note(crate::test_seam::Seen::PhotoUniformsWritten);
            queue.write_buffer(&slot.uniforms, 0, bytemuck::bytes_of(&uniforms));
            self.slots.get_mut(&drawn_at).expect("made above").written = Some(uniforms);
        }
        let slot = &self.slots[&drawn_at];
        let group = slot.group.clone();
        let p = self.pipeline(device, site.format);
        let Pipelines {
            quad,
            warped,
            over,
            clip_marks,
        } = &self.pipelines[p].1;
        let quad = match image.drawn {
            _ if marks_clipping => clip_marks,
            Drawn::Opaque => quad,
            Drawn::OverWhatIsBelow => over,
        };
        match mesh {
            Some((_, 0, _)) => {}
            Some((vertices, count, _)) => {
                pass.set_pipeline(warped);
                pass.set_bind_group(0, &group, &[]);
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.draw(0..count, 0..1);
            }
            None => {
                pass.set_pipeline(quad);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..4, 0..1);
            }
        }
    }
}

impl Compositor<State> for PhotoCompositor {
    fn render(&mut self, f: &mut Frame<'_, State>) {
        let key = f.device_key();
        if self.key != Some(key) {
            self.key = Some(key);
            self.gpu = Some(Gpu::new(f.device, f.pipeline_cache()));
            let vulkan = f
                .adapter()
                .is_none_or(|a| a.get_info().backend == wgpu::Backend::Vulkan);
            let shared = GpuContext::shared(f.device.clone(), f.queue.clone())
                .keeping_pipelines_in(f.pipeline_cache());
            crate::diag::log(format!(
                "pipelines_kept_on_disk={}",
                shared.keeps_pipelines_on_disk()
            ));
            self.shared = Some(shared.clone());
            f.rt.state
                .gpu_arrived(shared, vulkan || !cfg!(target_os = "android"));
        }
        if (self.shared.as_ref()).is_some_and(GpuContext::pipelines_compiled_since_last_saved) {
            f.note_pipeline_compiled();
        }
        let now = Instant::now();
        let gpu = self.gpu.as_mut().expect("made above");
        let (device, queue) = (f.device, f.queue);
        let clear = f.rt.clear_color();
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(device, queue, &mut f.rt.text.atlas, &f.rt.instances, f.size);
        let state = &f.rt.state;
        let frame = FrameFacts::of(state);
        let mut fading_until = None;
        gpu.begin_frame();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            let Some(image) = shown_image(state, &frame, site.mark) else {
                return;
            };
            let fade_started = image.arrival.and_then(|a| a.fade_start_drawn_at(now));
            let opacity = fade_in_opacity(fade_started, now);
            if opacity < 1.0 {
                fading_until = fading_until.max(fade_started.map(|t| t + FADE));
            }
            gpu.draw(device, queue, pass, site, &image, opacity);
        });
        gpu.end_frame();
        if crate::dynamic_range::THE_WINDOW_HOLDS_HDR {
            let headroom = f.edr_headroom();
            crate::dynamic_range::follow_the_screen(&mut f.rt.state, headroom);
        }
        if gpu.take_whether_pipelines_compiled_are_not_yet_on_disk() {
            f.note_pipeline_compiled();
        }
        self.fading_until = fading_until;
    }

    fn animating(&self) -> bool {
        self.fading_until
            .is_some_and(|until| Instant::now() < until)
    }

    fn release_gpu(&mut self) {
        self.gpu = None;
        self.key = None;
        if let Some(shared) = self.shared.take() {
            shared.mark_lost();
        }
    }
}

#[derive(Default)]
pub(crate) struct ViewGeometry {
    key: Option<(
        crate::session::SessionId,
        crate::document::DrawnVersion,
        Option<crate::stage::CropView>,
        Option<crate::state::EngineEpoch>,
    )>,
    record: Option<Arc<EditRecord>>,
    aspect: Option<crate::geometry::Aspect>,
    placements: Vec<(Arc<EditRecord>, Placement)>,
}

#[derive(Clone)]
pub(crate) enum Placement {
    Same,
    Warped(Arc<Warp>),
    Unknown,
}

impl State {
    fn view_geometry(&self) -> std::cell::RefMut<'_, ViewGeometry> {
        let at = self.engine.with_epoch();
        let key = (
            self.session.id(),
            self.session.doc.drawn_version(),
            crate::stage::crop_view(self),
            at.map(|at| at.epoch),
        );
        let eng = at.map(|at| at.eng);
        let mut g = self.view_geometry.borrow_mut();
        if g.key != Some(key) {
            let record = self.view_record(key.2);
            let aspect = eng.zip(record.as_ref()).and_then(|(eng, rec)| {
                let map = eng.output_map(Caller::Gesture, rec, rec).ok().flatten()?;
                Some(map.to_aspect())
                    .filter(|a| a.is_finite() && *a > 0.0)
                    .map(crate::geometry::Aspect::of_ratio)
            });
            *g = ViewGeometry {
                key: Some(key),
                record,
                aspect,
                placements: Vec::new(),
            };
        }
        g
    }

    pub(crate) fn view_aspect(&self) -> Option<crate::geometry::Aspect> {
        let placed = self.preview.0.as_ref()?.placed.clone()?;
        if matches!(self.placement(&placed), Placement::Unknown) {
            return None;
        }
        self.view_geometry().aspect
    }

    pub(crate) fn preview_record(&self) -> Option<Arc<EditRecord>> {
        self.view_geometry().record.clone()
    }

    pub(crate) fn placement(&self, placed: &Arc<EditRecord>) -> Placement {
        let mut g = self.view_geometry();
        if let Some((_, p)) = g.placements.iter().find(|(r, _)| Arc::ptr_eq(r, placed)) {
            return p.clone();
        }
        let p = match (self.engine.get(), &g.record) {
            (_, Some(now)) if Arc::ptr_eq(now, placed) || now == placed => Placement::Same,
            (Some(eng), Some(now)) => {
                match eng.output_map(Caller::Gesture, placed, now).ok().flatten() {
                    Some(map) => Warp::new(&map).map_or(Placement::Same, |w| {
                        let holds = frame_holds_the_whole_source(eng, placed);
                        if !holds && w.samples_beyond_its_frame() {
                            Placement::Unknown
                        } else {
                            Placement::Warped(Arc::new(w.whose_frame_holds_the_whole_source(holds)))
                        }
                    }),
                    None => Placement::Unknown,
                }
            }
            _ => Placement::Unknown,
        };
        g.placements.push((placed.clone(), p.clone()));
        p
    }

    pub(crate) fn warp_for(&self, placed: &Arc<EditRecord>) -> Option<Arc<Warp>> {
        match self.placement(placed) {
            Placement::Warped(w) => Some(w),
            Placement::Same | Placement::Unknown => None,
        }
    }
}

#[cfg(test)]
pub(crate) fn an_engine_for_test_images() -> &'static prism_core::Engine {
    static ENGINE: std::sync::OnceLock<prism_core::Engine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(|| {
        prism_core::engine::KeyedEngine::new(
            prism_core::testing::gpu(),
            prism_core::Registry::new(prism_core::DeviceLimits::MOBILE),
        )
        .engine
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const TARGET: (u32, u32) = (64, 32);
    const LEFT_SITE: [f32; 4] = [0.0, 0.0, 16.0, 16.0];
    const RIGHT_SITE: [f32; 4] = [40.0, 8.0, 16.0, 16.0];

    struct Target {
        gpu: GpuContext,
        tex: wgpu::Texture,
        size: (u32, u32),
        photo: Gpu,
        site_data: [f32; 4],
        srgb_blend: bool,
    }

    struct Draw<'a> {
        instance: &'a rune::render::Instance,
        mark: u32,
        data: [f32; 4],
        image: &'a ShownImage<'a>,
    }

    pub(crate) struct ScreenOfPhotos {
        size: (u32, u32),
        rgba: Vec<u8>,
    }

    impl ScreenOfPhotos {
        pub(crate) fn drawn_by(rt: &rune::Runtime<State>, size: (u32, u32)) -> Self {
            let frame = FrameFacts::of(&rt.state);
            let photos: Vec<_> = rt
                .effect_slots()
                .filter_map(|slot| Some((shown_image(&rt.state, &frame, slot.mark)?, slot)))
                .collect();
            let draws: Vec<Draw> = (photos.iter())
                .map(|(image, slot)| Draw {
                    instance: slot.instance,
                    mark: slot.mark,
                    data: slot.data,
                    image,
                })
                .collect();
            let mut screen = Target::of_size(size);
            screen.srgb_blend = true;
            screen.draw(&draws);
            Self {
                size,
                rgba: screen.rgba(),
            }
        }

        pub(crate) fn green_at(&self, x: u32, y: u32) -> f32 {
            self.rgba[((y * self.size.0 + x) * 4 + 1) as usize] as f32
        }
    }

    impl Target {
        fn new() -> Self {
            Self::of_size(TARGET)
        }

        fn of_size(size: (u32, u32)) -> Self {
            Self::with_texels(size, wgpu::TextureFormat::Rgba8Unorm)
        }

        fn with_texels(size: (u32, u32), format: wgpu::TextureFormat) -> Self {
            let gpu = prism_core::testing::gpu();
            let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("compositor test target"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let photo = Gpu::new(&gpu.device, None);
            Self {
                gpu,
                tex,
                size,
                photo,
                site_data: [0.0; 4],
                srgb_blend: false,
            }
        }

        fn frame(&mut self, image: &ShownImage, mark: u32, rects: &[[f32; 4]]) {
            let instances: Vec<rune::render::Instance> = rects
                .iter()
                .map(|&rect| {
                    let mut i: rune::render::Instance = bytemuck::Zeroable::zeroed();
                    i.rect = rect;
                    i.clip = [0.0, 0.0, self.size.0 as f32, self.size.1 as f32];
                    i
                })
                .collect();
            let data = self.site_data;
            let draws: Vec<Draw> = (instances.iter())
                .map(|instance| Draw {
                    instance,
                    mark,
                    data,
                    image,
                })
                .collect();
            self.draw(&draws);
        }

        fn draw(&mut self, draws: &[Draw]) {
            let view = self.tex.create_view(&Default::default());
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            self.photo.begin_frame();
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("compositor test"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                for (index, draw) in draws.iter().enumerate() {
                    let site = EffectSite {
                        index: index as u32,
                        instance: draw.instance,
                        mark: draw.mark,
                        data: draw.data,
                        scale: 1.0,
                        opacity: 1.0,
                        slant: 0.0,
                        format: self.tex.format(),
                        origin: [0.0, 0.0],
                        size: [self.size.0, self.size.1],
                        scissor: [0, 0, self.size.0, self.size.1],
                        in_layer: false,
                        srgb_blend: self.srgb_blend,
                        backdrop: None,
                        fade_stops: [0.0, 0.0],
                    };
                    self.photo.draw(
                        &self.gpu.device,
                        &self.gpu.queue,
                        &mut pass,
                        &site,
                        draw.image,
                        1.0,
                    );
                }
            }
            self.photo.end_frame();
            self.gpu.queue.submit([encoder.finish()]);
        }

        fn alpha_at(&self, x: u32, y: u32) -> u8 {
            self.rgba_at(x, y)[3]
        }

        fn rgba_at(&self, x: u32, y: u32) -> [u8; 4] {
            let at = ((y * self.size.0 + x) * 4) as usize;
            self.rgba()[at..at + 4].try_into().expect("four channels")
        }

        fn light_at(&self, x: u32, y: u32) -> [f32; 4] {
            let texels = self.rgba();
            let channels = texels.as_chunks::<2>().0;
            let at = ((y * self.size.0 + x) * 4) as usize;
            std::array::from_fn(|c| half::f16::from_le_bytes(channels[at + c]).to_f32())
        }

        fn rgba(&self) -> Vec<u8> {
            prism_core::gpu::read_texture_raw(&self.gpu, &self.tex).expect("the target reads back")
        }
    }

    fn shown(image: &GpuImage, warp: Option<Arc<Warp>>) -> ShownImage<'static> {
        ShownImage {
            tex: image.0.as_ref().expect("an uploaded image").tex.clone(),
            texels: image.0.as_ref().expect("an uploaded image").texels(),
            covers: image.0.as_ref().expect("an uploaded image").covers,
            uv: UvRect::WHOLE,
            warp,
            arrival: None,
            fills: false,
            drawn: Drawn::Opaque,
        }
    }

    const PHOTO: Size = Size::new(1500, 1001);
    const SCREEN: (u32, u32) = (500, 340);
    const MARKS_AT: [f32; 2] = [0.08, 0.92];

    fn a_photo_with_marks_near_every_edge(x: u32, y: u32) -> f32 {
        const MARK_SIGMA_PX: f32 = 14.0;
        let marks = |px: u32, edge: u32| -> f32 {
            (MARKS_AT.iter())
                .map(|at| (px as f32 + 0.5 - at * edge as f32) / MARK_SIGMA_PX)
                .map(|sigmas| (-0.5 * sigmas * sigmas).exp())
                .sum()
        };
        0.45 * (marks(x, PHOTO.w) + marks(y, PHOTO.h))
    }

    fn marks_on_screen(image: &GpuImage) -> [f32; 4] {
        let mut screen = Target::of_size(SCREEN);
        screen.site_data[SITE_DATA_FIT] = 1.0;
        let (w, h) = SCREEN;
        screen.frame(&shown(image, None), 1, &[[0.0, 0.0, w as f32, h as f32]]);
        let rgba = screen.rgba();
        let green = |x: u32, y: u32| rgba[((y * w + x) * 4 + 1) as usize] as f32;
        let centre_of_light = |from: u32, to: u32, light: &dyn Fn(u32) -> f32| {
            let (moment, total) = (from..to)
                .map(|px| (px, light(px)))
                .fold((0.0, 0.0), |(m, t), (px, l)| {
                    (m + (px as f32 + 0.5) * l, t + l)
                });
            moment / total
        };
        let across = |x: u32| green(x, h / 2);
        let down = |y: u32| green(w / 2, y);
        [
            centre_of_light(0, w / 2, &across),
            centre_of_light(w / 2, w, &across),
            centre_of_light(0, h / 2, &down),
            centre_of_light(h / 2, h, &down),
        ]
    }

    struct OpenedPhoto {
        eng: prism_core::engine::KeyedEngine,
        _source: prism_core::Source,
        rec: Arc<EditRecord>,
    }

    impl OpenedPhoto {
        fn of(img: prism_core::io::SourceImage) -> Self {
            let eng =
                crate::engine_host::make_engine(prism_core::testing::gpu()).expect("an engine");
            let (source, mut rec) = eng.engine.add_source(img).expect("the photo opens");
            if rec.raw().is_some() {
                rec.edit(eng.engine.registry(), |rec| {
                    crate::open::add_default_raw_tools(
                        &eng.engine,
                        rec,
                        &crate::open::DEFAULT_RAW_TOOLS,
                    )
                });
            }
            Self {
                eng,
                _source: source,
                rec: Arc::new(rec),
            }
        }

        fn marks_at(
            &self,
            quality: crate::Quality,
            detail: crate::drag_detail::DragDetail,
            dragged: Option<prism_core::edit::InstanceId>,
        ) -> [f32; 4] {
            let on_screen_px = SCREEN.0 as f32;
            let photo = crate::render::WholePhoto {
                rec: self.rec.clone(),
                shown: crate::render::Shown::Edit,
                generation: 0,
                quality,
                crop_view: None,
                edit_rev: crate::document::DrawnVersion::default(),
                binned: false,
                live: dragged,
                detail: crate::fit_size::PreviewDetail {
                    fit: crate::fit_size::tests::room_showing_px(on_screen_px, on_screen_px),
                    interactive_long_edge: on_screen_px * detail.screen_share,
                },
                priority: crate::render::Priority::Visible,
            };
            let preview = (photo.render(&self.eng.engine, prism_core::render::NEVER_STALE))
                .expect("the preview renders");
            marks_on_screen(&preview.image)
        }

        fn every_drag_shows_the_photo_where_its_release_does(
            &self,
            dragged: Option<prism_core::edit::InstanceId>,
        ) {
            const TOO_LITTLE_TO_SEE_PX: f32 = 0.1;
            let released = self.marks_at(
                crate::Quality::Final,
                crate::drag_detail::DragDetail::FULL,
                None,
            );
            for detail in crate::drag_detail::DETAILS_SHARPEST_FIRST {
                let dragging = self.marks_at(crate::Quality::Interactive, detail, dragged);
                for (while_dragging, once_released) in dragging.iter().zip(released) {
                    assert!(
                        (while_dragging - once_released).abs() < TOO_LITTLE_TO_SEE_PX,
                        "{detail:?} jumps on release: {dragging:?} becomes {released:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_drag_at_any_detail_shows_the_photo_exactly_where_its_release_does() {
        let img = prism_core::testing::rgb_source("marks", PHOTO, |x, y| {
            [a_photo_with_marks_near_every_edge(x, y); 3]
        });
        OpenedPhoto::of(img).every_drag_shows_the_photo_where_its_release_does(None);
    }

    #[test]
    fn a_drag_of_a_raw_tool_shows_the_photo_exactly_where_its_release_does() {
        let img = prism_core::testing::mosaic_source(
            "raw marks",
            PHOTO,
            prism_core::io::Cfa::bayer("RGGB"),
            a_photo_with_marks_near_every_edge,
        );
        let photo = OpenedPhoto::of(img);
        let denoise = photo.rec.raw().expect("a raw block").tools[0].id();
        photo.every_drag_shows_the_photo_where_its_release_does(Some(denoise));
    }

    fn an_unmoving_warp() -> Arc<Warp> {
        let n = WARP_CELLS;
        let from = (0..=n)
            .flat_map(|j| (0..=n).map(move |i| [i as f32 / n as f32, j as f32 / n as f32]))
            .collect();
        Arc::new(Warp {
            aspect: crate::geometry::Aspect::SQUARE,
            from,
            beyond_its_frame_is_beyond_the_source: false,
        })
    }

    fn photo_buffers_made() -> usize {
        crate::test_seam::count(crate::test_seam::Seen::PhotoBufferMade)
    }

    #[test]
    fn the_same_image_at_two_sites_shows_at_both() {
        let mut target = Target::new();
        let image = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let mark = image.mark().expect("an uploaded image has a mark");
        target.frame(&shown(&image, None), mark, &[LEFT_SITE, RIGHT_SITE]);
        assert_eq!(target.alpha_at(8, 8), 255, "the first site shows the image");
        assert_eq!(target.alpha_at(48, 16), 255, "the second site shows it too");
        assert_eq!(target.alpha_at(28, 16), 0, "nothing between the sites");
    }

    #[test]
    fn neighbouring_tiles_meet_without_a_gap_wherever_their_edge_falls_in_a_screen_pixel() {
        let white = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let tile = |warp: Option<Arc<Warp>>, uv: UvRect| ShownImage {
            uv,
            ..shown(&white, warp)
        };
        let (w, h) = TARGET;
        let whole_photo = [0.0, 0.0, w as f32, h as f32];
        let mut target = Target::new();
        for sixty_fourths in 0..64 {
            let edge = (20.0 + sixty_fourths as f32 / 64.0) / w as f32;
            for warp in [None, Some(an_unmoving_warp())] {
                let left = tile(warp.clone(), UvRect::new(0.0, 0.0, edge, 1.0));
                let right = tile(warp.clone(), UvRect::new(edge, 0.0, 1.0, 1.0));
                let mut instance: rune::render::Instance = bytemuck::Zeroable::zeroed();
                instance.rect = whole_photo;
                instance.clip = whole_photo;
                target.draw(&[&left, &right].map(|image| Draw {
                    instance: &instance,
                    mark: 1,
                    data: [0.0; 4],
                    image,
                }));
                let gaps = (0..w).filter(|&x| target.alpha_at(x, h / 2) < 255).count();
                assert_eq!(gaps, 0, "an edge at {edge}, warped: {}", warp.is_some());
            }
        }
    }

    #[test]
    fn a_frame_with_nothing_changed_makes_no_buffer() {
        let mut target = Target::new();
        let image = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, None);
        target.frame(&image, mark, &[LEFT_SITE, RIGHT_SITE]);
        let first = photo_buffers_made();
        assert!(first > 0, "the first frame makes the sites' buffers");
        target.frame(&image, mark, &[LEFT_SITE, RIGHT_SITE]);
        assert_eq!(photo_buffers_made(), first, "the second frame reuses them");
    }

    fn photo_uniforms_written() -> usize {
        crate::test_seam::count(crate::test_seam::Seen::PhotoUniformsWritten)
    }

    #[test]
    fn a_frame_with_nothing_changed_writes_no_uniforms_but_a_moved_site_does() {
        let mut target = Target::new();
        let image = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, None);
        target.frame(&image, mark, &[LEFT_SITE, RIGHT_SITE]);
        let first = photo_uniforms_written();
        assert_eq!(first, 2, "the first frame writes each site's uniforms");
        target.frame(&image, mark, &[LEFT_SITE, RIGHT_SITE]);
        assert_eq!(
            photo_uniforms_written(),
            first,
            "an unchanged frame writes none"
        );
        let moved = [
            RIGHT_SITE[0] + 2.0,
            RIGHT_SITE[1],
            RIGHT_SITE[2],
            RIGHT_SITE[3],
        ];
        target.frame(&image, mark, &[LEFT_SITE, moved]);
        assert_eq!(
            photo_uniforms_written(),
            first + 1,
            "only the moved site writes"
        );
        assert_eq!(
            target.alpha_at(57, 16),
            255,
            "the moved site shows where it moved to"
        );
    }

    #[test]
    fn a_warped_image_that_moves_keeps_its_mesh() {
        let mut target = Target::new();
        let image = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, Some(an_unmoving_warp()));
        target.frame(&image, mark, &[LEFT_SITE]);
        let first = photo_buffers_made();
        target.frame(&image, mark, &[RIGHT_SITE]);
        assert_eq!(
            photo_buffers_made(),
            first,
            "the frame rect is a uniform, so a zoom step makes no vertex buffer"
        );
        assert_eq!(
            target.alpha_at(48, 16),
            255,
            "the mesh is drawn at the new rect"
        );
        assert_eq!(target.alpha_at(8, 8), 0, "and not at the old one");
    }

    const THREE_TEXELS_WIDE: [f32; 4] = [0.0, 0.0, 48.0, 16.0];

    fn highlight_shadow_and_midtone() -> Vec<u8> {
        [[255, 10, 10, 255], [0, 50, 50, 255], [120, 120, 120, 255]].concat()
    }

    fn marking(shadows: bool, highlights: bool) -> [f32; 4] {
        let mut data = [0.0; 4];
        data[SITE_DATA_NEAREST] = flag(true);
        data[SITE_DATA_MARK_SHADOWS] = flag(shadows);
        data[SITE_DATA_MARK_HIGHLIGHTS] = flag(highlights);
        data
    }

    #[test]
    fn clip_marks_paint_highlights_red_and_shadows_blue_only_when_asked() {
        let mut target = Target::new();
        target.srgb_blend = true;
        let image = GpuImage::upload(
            an_engine_for_test_images(),
            3,
            1,
            &highlight_shadow_and_midtone(),
        );
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, None);
        target.site_data = marking(true, true);
        target.frame(&image, mark, &[THREE_TEXELS_WIDE]);
        let [r, _, b, a] = target.rgba_at(8, 8);
        assert!(a == 220 && r > b, "a highlight is marked red: {r} {b} {a}");
        let [r, _, b, a] = target.rgba_at(24, 8);
        assert!(a == 220 && b > r, "a shadow is marked blue: {r} {b} {a}");
        assert_eq!(target.alpha_at(40, 8), 0, "a midtone stays unmarked");
        target.site_data = marking(false, true);
        target.frame(&image, mark, &[THREE_TEXELS_WIDE]);
        assert_eq!(target.alpha_at(8, 8), 220, "highlights still marked");
        assert_eq!(target.alpha_at(24, 8), 0, "shadows stay unmarked");
    }

    const HDR_PEAK: f32 = 3.0;

    fn an_hdr_image_of(lights: &[f32]) -> GpuImage {
        let eng = an_engine_for_test_images();
        let size = Size::new(lights.len() as u32, 1);
        let tex = display_texture_in(eng.gpu(), size, HDR_DISPLAY_FORMAT);
        let texels: Vec<u8> = lights
            .iter()
            .flat_map(|&light| [light, light, light, 1.0])
            .flat_map(|channel| half::f16::from_f32(channel).to_le_bytes())
            .collect();
        eng.gpu().queue.write_texture(
            tex.as_image_copy(),
            &texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.w * prism_core::gpu::texel_bytes(HDR_DISPLAY_FORMAT)),
                rows_per_image: None,
            },
            tex.size(),
        );
        eng.fill_display_mips(&tex);
        let mut drawn_for = EditRecord::new(prism_core::edit::SourceRef {
            id: prism_core::edit::SourceId("hdr".into()),
            content_hash: 0,
        });
        drawn_for.edit(eng.registry(), |rec| {
            rec.set_output(prism_core::OutputTarget::of_an_hdr_screen(
                prism_core::TimesSdrWhite::new(HDR_PEAK),
            ));
        });
        GpuImage::of(eng.gpu(), tex, Some(Arc::new(drawn_for)), CoveredShare::ALL)
    }

    #[test]
    fn hdr_light_past_white_reaches_a_window_that_blends_in_either_space() {
        const LIGHTS: [f32; 3] = [0.18, 1.0, 2.5];
        let image = an_hdr_image_of(&LIGHTS);
        let mark = image.mark().unwrap();
        let mut target = Target::with_texels(TARGET, wgpu::TextureFormat::Rgba16Float);
        target.site_data = marking(false, false);
        for srgb_blend in [false, true] {
            target.srgb_blend = srgb_blend;
            target.frame(&shown(&image, None), mark, &[THREE_TEXELS_WIDE]);
            for (x, light) in [8, 24, 40].into_iter().zip(LIGHTS) {
                let wanted = match srgb_blend {
                    false => light,
                    true => 1.055 * light.powf(1.0 / 2.4) - 0.055,
                };
                let [red, ..] = target.light_at(x, 8);
                assert!(
                    (red - wanted).abs() < 0.01,
                    "srgb {srgb_blend} light {light}: {red}, not {wanted}"
                );
            }
        }
    }

    #[test]
    fn a_crop_of_an_hdr_picture_keeps_its_light() {
        let whole = an_hdr_image_of(&[0.2, 2.5]);
        let crop = whole.crop(an_engine_for_test_images(), [1, 0, 2, 1], whole.placed());
        assert_eq!(crop.brightest_light(), 2.5);
        assert_eq!(whole.texel_bytes(), 8);
    }

    #[test]
    fn hdr_highlights_are_marked_at_the_screens_peak_and_not_at_white() {
        let image = an_hdr_image_of(&[1.5, HDR_PEAK, 0.0]);
        let mark = image.mark().unwrap();
        let mut target = Target::new();
        target.srgb_blend = true;
        target.site_data = marking(true, true);
        target.frame(&shown(&image, None), mark, &[THREE_TEXELS_WIDE]);
        assert_eq!(
            target.alpha_at(8, 8),
            0,
            "brighter than white is not clipped"
        );
        let [r, _, b, a] = target.rgba_at(24, 8);
        assert!(a == 220 && r > b, "the peak is: {r} {b} {a}");
        let [r, _, b, a] = target.rgba_at(40, 8);
        assert!(a == 220 && b > r, "black is a shadow: {r} {b} {a}");
    }

    #[test]
    fn a_photo_blended_in_srgb_is_sampled_by_the_hardware_to_its_own_codes() {
        let mut target = Target::new();
        target.srgb_blend = true;
        const CODES: [u8; 4] = [200, 100, 50, 255];
        let image = GpuImage::upload(an_engine_for_test_images(), 4, 4, &CODES.repeat(16));
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, None);
        for nearest in [false, true] {
            target.site_data[SITE_DATA_NEAREST] = flag(nearest);
            target.frame(&image, mark, &[LEFT_SITE]);
            let got = target.rgba_at(8, 8);
            assert!(
                got.iter().zip(CODES).all(|(&g, c)| g.abs_diff(c) <= 1),
                "nearest {nearest}: {got:?}"
            );
        }
    }

    fn decoded(code: u8) -> f32 {
        let x = code as f32 / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    }

    #[test]
    fn a_photo_blended_in_linear_light_is_decoded_then_filtered_by_the_hardware() {
        let mut target = Target::new();
        const BRIGHT: u8 = 200;
        let image = GpuImage::upload(
            an_engine_for_test_images(),
            2,
            1,
            &[[0, 0, 0, 255], [BRIGHT, BRIGHT, BRIGHT, 255]].concat(),
        );
        let mark = image.mark().expect("an uploaded image has a mark");
        let image = shown(&image, None);
        target.frame(&image, mark, &[LEFT_SITE]);
        for x in 0..16u32 {
            let f = (((x as f32 + 0.5) / 16.0) * 2.0 - 0.5).clamp(0.0, 1.0);
            let want = f * decoded(BRIGHT) * 255.0;
            let got = target.rgba_at(x, 8)[0] as f32;
            assert!((got - want).abs() <= 2.0, "x {x}: got {got}, want {want}");
        }
        let mid = target.rgba_at(8, 8)[0] as f32;
        let mixed_in_encoded_space = decoded((BRIGHT as f32 * 0.5625) as u8) * 255.0;
        assert!(
            mid - mixed_in_encoded_space > 20.0,
            "texels mix after decoding, not before: {mid} vs {mixed_in_encoded_space}"
        );
        target.site_data[SITE_DATA_NEAREST] = flag(true);
        target.frame(&image, mark, &[LEFT_SITE]);
        let want = decoded(BRIGHT) * 255.0;
        assert_eq!(target.rgba_at(4, 8)[0], 0, "nearest takes the left texel");
        let got = target.rgba_at(12, 8)[0] as f32;
        assert!(
            (got - want).abs() <= 1.0,
            "nearest decodes: {got} vs {want}"
        );
    }

    fn light_of(code: u8, srgb_blend: bool) -> f32 {
        match srgb_blend {
            true => decoded(code),
            false => code as f32 / 255.0,
        }
    }

    fn level_codes(image: &GpuImage, level: u32) -> Vec<u8> {
        let shown = image.0.as_ref().expect("a non-empty image");
        let size = wgpu::Extent3d {
            width: (shown.tex.width() >> level).max(1),
            height: (shown.tex.height() >> level).max(1),
            depth_or_array_layers: 1,
        };
        let held = shown.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("one display level"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: shown.tex.format(),
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut enc = (shown.gpu.device).create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: level,
                ..shown.tex.as_image_copy()
            },
            held.as_image_copy(),
            size,
        );
        shown.gpu.queue.submit([enc.finish()]);
        prism_core::gpu::read_texture_raw(&shown.gpu, &held).expect("the level reads back")
    }

    fn noisy_codes(w: u32, h: u32) -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| [i.wrapping_mul(97), i.wrapping_mul(31) >> 3, i >> 5])
            .collect::<Vec<u32>>()
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r as u8, g as u8, b as u8, u8::MAX])
            .collect()
    }

    fn uploaded_part(whole: &GpuImage, [x0, y0, x1, y1]: [u32; 4]) -> GpuImage {
        let codes = level_codes(whole, 0);
        let row = whole.size().0 as usize * 4;
        let part: Vec<u8> = (y0 as usize..y1 as usize)
            .flat_map(|y| &codes[y * row + x0 as usize * 4..y * row + x1 as usize * 4])
            .copied()
            .collect();
        GpuImage::upload(an_engine_for_test_images(), x1 - x0, y1 - y0, &part)
    }

    #[test]
    fn every_level_of_a_crop_equals_the_level_built_from_the_crop_alone() {
        let eng = an_engine_for_test_images();
        let aligned = [[0, 0, 128, 96], [128, 0, 256, 96], [128, 96, 256, 160]];
        let unaligned = [[0, 0, 128, 96], [3, 5, 90, 71], [255, 0, 256, 160]];
        for ((w, h), rects) in [
            ((256, 160), aligned),
            ((256, 160), unaligned),
            ((257, 163), aligned),
        ] {
            let whole = GpuImage::upload(eng, w, h, &noisy_codes(w, h));
            for (rect, crop) in
                rects
                    .iter()
                    .zip(whole.crop_all(eng, &rects.map(|r| (r, CoveredShare::ALL)), None))
            {
                let alone = uploaded_part(&whole, *rect);
                let levels = alone.0.as_ref().unwrap().tex.mip_level_count();
                assert_eq!(crop.0.as_ref().unwrap().tex.mip_level_count(), levels);
                for level in 0..levels {
                    assert_eq!(
                        level_codes(&crop, level),
                        level_codes(&alone, level),
                        "level {level} of {rect:?} in {w}x{h}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_image_without_mips_is_cropped_with_mips_of_its_own() {
        let eng = an_engine_for_test_images();
        let whole = GpuImage::upload(eng, 128, 128, &noisy_codes(128, 128));
        let flat = whole.sampled_every(eng, 1).expect("a non-empty image");
        assert_eq!(flat.0.as_ref().unwrap().tex.mip_level_count(), 1);
        let rect = [0, 0, 64, 64];
        let crop = flat.crop(eng, rect, None);
        let alone = uploaded_part(&whole, rect);
        assert_eq!(level_codes(&crop, 3), level_codes(&alone, 3));
    }

    #[test]
    fn aligned_crops_take_their_mips_from_the_whole_without_building_any() {
        let gpu = prism_core::testing::gpu();
        let registry = prism_core::Registry::new(prism_core::DeviceLimits::MOBILE);
        let eng = prism_core::engine::KeyedEngine::new(gpu, registry).engine;
        let whole = GpuImage::upload(&eng, 1024, 512, &noisy_codes(1024, 512));
        let mips_built_for = |rects: &[[u32; 4]]| {
            let before = eng.debug_stats().gpu;
            whole.crop_all(
                &eng,
                &rects
                    .iter()
                    .map(|&r| (r, CoveredShare::ALL))
                    .collect::<Vec<_>>(),
                None,
            );
            (eng.debug_stats().gpu - before).bind_groups_created
        };
        assert_eq!(mips_built_for(&[[0, 0, 512, 512], [512, 0, 1024, 512]]), 0);
        assert_eq!(mips_built_for(&[[0, 0, 512, 512], [1, 0, 513, 512]]), 5);
    }

    #[test]
    fn a_photo_shrunk_far_below_its_pixels_averages_their_light_instead_of_skipping_some() {
        const STRIPE_TEXELS: usize = 2;
        const SHRINK: usize = 10;
        const HALF_THE_LIGHT: f32 = 0.5;
        let side = LEFT_SITE[2] as usize * SHRINK;
        let stripes: Vec<u8> = (0..side * side)
            .flat_map(|i| {
                let lit = (i % side / STRIPE_TEXELS).is_multiple_of(2);
                let code = if lit { 255 } else { 0 };
                [code, code, code, 255]
            })
            .collect();
        let eng = an_engine_for_test_images();
        let uploaded = GpuImage::upload(eng, side as u32, side as u32, &stripes);
        let wider = GpuImage::upload(eng, 2 * side as u32, side as u32, &stripes.repeat(2));
        let cropped = wider.crop(eng, [0, 0, side as u32, side as u32], None);
        for (what, image) in [("uploaded", &uploaded), ("cropped", &cropped)] {
            let mark = image.mark().expect("an uploaded image has a mark");
            for srgb_blend in [true, false] {
                let mut target = Target::new();
                target.srgb_blend = srgb_blend;
                for drawn in [Drawn::Opaque, Drawn::OverWhatIsBelow] {
                    let shown = ShownImage {
                        drawn,
                        ..shown(image, None)
                    };
                    target.frame(&shown, mark, &[LEFT_SITE]);
                    for x in 2..14 {
                        let [grey, _, _, alpha] = target.rgba_at(x, 8);
                        let light = light_of(grey, srgb_blend);
                        assert!(
                            (light - HALF_THE_LIGHT).abs() < 0.1 && alpha == 255,
                            "{what} {drawn:?} srgb {srgb_blend} x {x}: {grey} {alpha}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_new_image_at_the_same_site_reuses_the_retired_uniform_buffer() {
        let mut target = Target::new();
        let first = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let second = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        let (first_mark, second_mark) = (first.mark().unwrap(), second.mark().unwrap());
        target.frame(&shown(&first, None), first_mark, &[LEFT_SITE]);
        target.frame(&shown(&second, None), second_mark, &[LEFT_SITE]);
        let made = photo_buffers_made();
        let third = GpuImage::upload(an_engine_for_test_images(), 4, 4, &[255u8; 4 * 4 * 4]);
        target.frame(&shown(&third, None), third.mark().unwrap(), &[LEFT_SITE]);
        assert_eq!(
            photo_buffers_made(),
            made,
            "each slider frame's new preview takes the buffer the last one left"
        );
        assert_eq!(target.alpha_at(8, 8), 255, "and is drawn");
    }

    #[test]
    fn photo_shader_validates_and_its_pipelines_build() {
        let gpu = prism_core::testing::gpu();
        gpu.with_error_scopes(|| -> Result<(), prism_core::gpu::GpuError> {
            let mut photo = Gpu::new(&gpu.device, None);
            photo.pipeline(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            Ok(())
        })
        .expect("photo pipelines build");
    }
}
