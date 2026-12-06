//! Photo images on the GPU, drawn by Rune at `El::effect` slots.
//!
//! Prism's engine renders with Rune's own wgpu device ([`PhotoCompositor`] hands it over on
//! the first frame), so a render lands in a texture that Rune samples in place: no readback,
//! CPU copy or upload on the way to the screen. A [`GpuImage`] is such a texture plus the
//! effect mark its element carries ([`GpuImage::paint`]); the compositor finds the images the
//! view shows ([`shown_images`]) and paints each at its slot, clipped and transformed like
//! any element.
//!
//! An image rendered from a record carries that record, its placement
//! ([`GpuImage::of`]). When the view's geometry has moved on since (a rotate, a crop,
//! the crop view's uncropped frame), the compositor draws the image through a [`Warp`]: a
//! mesh that puts each of its pixels where the current geometry puts that source point. A
//! stale image can be stale in content, never in position.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use prism_core::engine::display_texture;
use prism_core::{EditRecord, GpuContext, OutputMap, Size};
use rune::compose::{Compositor, DeviceKey, Frame};
use rune::render::{CLIP_WGSL, EffectSite};
use rune::{El, ImageFilter};
use wgpu::util::DeviceExt;

use crate::state::State;
use crate::stage::crop_view;

/// A photo image on the GPU (RGBA8, display-encoded), or nothing. Cheap to clone: clones
/// share the texture.
#[derive(Clone, Default)]
pub(crate) struct GpuImage(Option<Arc<Shown>>);

struct Shown {
    /// The `El::effect` mark of every element showing this texture.
    mark: u32,
    tex: wgpu::Texture,
    gpu: GpuContext,
    /// The record the image is a render of, when it shows that record's whole output or a
    /// part of it at a known place ([`ShownImage::uv`]).
    placed: Option<Arc<EditRecord>>,
}

/// Effect marks for photo images; 0 is Rune's "no mark".
static NEXT_MARK: AtomicU32 = AtomicU32::new(1);

impl GpuImage {
    pub(crate) fn new() -> Self {
        Self(None)
    }

    /// Shows `tex`, a [`display_texture`] made on `gpu`'s device: a render of `placed`
    /// when it is given.
    pub(crate) fn of(gpu: &GpuContext, tex: wgpu::Texture, placed: Option<Arc<EditRecord>>) -> Self {
        Self(Some(Arc::new(Shown {
            mark: NEXT_MARK.fetch_add(1, Ordering::Relaxed),
            tex,
            gpu: gpu.clone(),
            placed,
        })))
    }

    /// Uploads `w × h` RGBA8 pixels (an embedded JPEG, a scene's photo).
    pub(crate) fn upload(gpu: &GpuContext, w: u32, h: u32, rgba: &[u8]) -> Self {
        if w == 0 || h == 0 || rgba.len() != w as usize * h as usize * 4 {
            return Self::new();
        }
        let tex = display_texture(&gpu.device, Size::new(w, h));
        gpu.queue.write_texture(
            tex.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: None,
            },
            tex.size(),
        );
        Self::of(gpu, tex, None)
    }

    /// A copy of the `[x0, y0, x1, y1]` texel rectangle, made on the GPU, placed as a render
    /// of `placed`.
    pub(crate) fn crop(&self, rect: [u32; 4], placed: Option<Arc<EditRecord>>) -> Self {
        let Some(s) = &self.0 else {
            return Self::new();
        };
        let [x0, y0, x1, y1] = rect;
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        if w == 0 || h == 0 || x1 > s.tex.width() || y1 > s.tex.height() {
            return Self::new();
        }
        let tex = display_texture(&s.gpu.device, Size::new(w, h));
        let mut enc = s.gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                ..s.tex.as_image_copy()
            },
            tex.as_image_copy(),
            tex.size(),
        );
        s.gpu.queue.submit([enc.finish()]);
        Self::of(&s.gpu, tex, placed)
    }

    /// `(width, height)`, `(0, 0)` when empty.
    pub(crate) fn size(&self) -> (u32, u32) {
        self.0
            .as_ref()
            .map_or((0, 0), |s| (s.tex.width(), s.tex.height()))
    }

    fn mark(&self) -> Option<u32> {
        self.0.as_ref().map(|s| s.mark)
    }

    /// Reads the pixels back (waits for the GPU): for the rare CPU consumers (a library
    /// thumbnail, the photo histogram) and tests, never for display.
    pub(crate) fn with_rgba<R>(&self, f: impl FnOnce(u32, u32, &[u8]) -> R) -> Option<R> {
        let s = self.0.as_ref()?;
        let rgba = prism_core::gpu::read_texture_raw(&s.gpu, &s.tex).ok()?;
        Some(f(s.tex.width(), s.tex.height(), &rgba))
    }

    pub(crate) fn to_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let s = self.0.as_ref()?;
        let rgba = prism_core::gpu::read_texture_raw(&s.gpu, &s.tex).ok()?;
        Some((s.tex.width(), s.tex.height(), rgba))
    }

    /// `e` showing this image stretched over its box. `e` is unchanged when the image is
    /// empty.
    pub(crate) fn paint(&self, e: El, filter: ImageFilter) -> El {
        self.slot(e, matches!(filter, ImageFilter::Nearest), false)
    }

    /// `e` showing this image as large as fits in its box, centred, at its own aspect
    /// (`SurfaceFit::Fit`).
    pub(crate) fn paint_fit(&self, e: El) -> El {
        self.slot(e, false, true)
    }

    fn slot(&self, e: El, nearest: bool, fit: bool) -> El {
        let Some(mark) = self.mark() else {
            return e;
        };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        e.effect(mark)
            .effect_data([flag(nearest), flag(fit), 0.0, 0.0])
    }
}

/// One image the stage can show ([`shown_images`]).
pub(crate) struct ShownImage {
    tex: wgpu::Texture,
    /// The part of its record's output frame the image covers, `[x0, y0, x1, y1]` as
    /// fractions of the frame: everything for the fit preview, a tile's share for a tile.
    uv: [f32; 4],
    /// How to draw it where the view's current geometry puts it; `None` draws it as laid out.
    warp: Option<Arc<Warp>>,
    /// It fades in over what is under it the first time it shows ([`FADE_SECS`]).
    fades: bool,
    /// Drawn as the fit layer through a warp, the frame it does not reach is painted white,
    /// as a render shows the uncovered frame. Off while the view moves to another crop view
    /// (entering or leaving the crop view): what it does not reach there is photo still
    /// rendering, so it stays the stage's background.
    fills: bool,
}

/// How long a new tile takes to fade in over the coarser layers under it.
const FADE_SECS: f32 = 0.15;

impl ShownImage {
    /// The texture's `(width, height)`.
    #[cfg(test)]
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.tex.width(), self.tex.height())
    }
}

/// Every image the stage can show, by mark: the fit preview, the held original and the
/// cached pyramid tiles. A mark the view doesn't use is simply never drawn.
pub(crate) fn shown_images(s: &State) -> HashMap<u32, ShownImage> {
    let mut out = HashMap::new();
    let fills = s.base_crop_view == crop_view(s);
    let mut add = |img: &GpuImage, uv: [f32; 4], fades: bool, warps: bool| {
        if let Some(sh) = &img.0 {
            let warp = sh.placed.as_ref().filter(|_| warps).and_then(|r| s.warp_for(r));
            out.insert(
                sh.mark,
                ShownImage {
                    tex: sh.tex.clone(),
                    uv,
                    warp,
                    fades,
                    fills,
                },
            );
        }
    };
    add(&s.preview, [0.0, 0.0, 1.0, 1.0], false, true);
    // The held original at fit is the photo as shot, geometry and all undone: drawn as laid
    // out, at its own aspect. (Zoomed in, its tiles keep the geometry so the view holds.)
    // Mask mode's hold is the edit without one mask, so it lines up with the view.
    if let Some(o) = &s.original_fit {
        add(&o.pixels, [0.0, 0.0, 1.0, 1.0], false, o.without.is_some());
    }
    for tile in s.tile_cache.tiles() {
        add(&tile.pixels, tile.uv, tile.fades, true);
    }
    out
}

/// How the fit preview draws now ([`State::warp_for`]), for tests.
#[cfg(test)]
pub(crate) fn preview_warp(s: &State) -> Option<Arc<Warp>> {
    s.preview.0.as_ref()?.placed.as_ref().and_then(|r| s.warp_for(r))
}

/// Whether the fit preview paints the frame it does not reach white ([`ShownImage::fills`]),
/// for tests.
#[cfg(test)]
pub(crate) fn preview_fills(s: &State) -> bool {
    shown_images(s)
        .get(&s.preview.mark().unwrap_or(u32::MAX))
        .is_some_and(|i| i.fills)
}

/// Whether the held original at fit draws warped ([`shown_images`]), for tests.
#[cfg(test)]
pub(crate) fn original_fit_warped(s: &State) -> bool {
    let Some(o) = &s.original_fit else { return false };
    shown_images(s)
        .get(&o.pixels.mark().unwrap_or(u32::MAX))
        .is_some_and(|i| i.warp.is_some())
}

/// Grid cells per side of a [`Warp`] mesh.
pub(crate) const WARP_CELLS: usize = 24;

/// Where the view's current geometry puts the pixels of an image rendered with other
/// geometry: for each point of a grid over the current output frame, the same source point
/// in the image's output frame, as fractions of each frame ([`OutputMap::to_from`]).
pub(crate) struct Warp {
    /// The current output frame's aspect (width / height).
    aspect: f32,
    /// `(WARP_CELLS + 1)²` points, row by row.
    from: Vec<[f32; 2]>,
}

impl Warp {
    /// `None` when nothing moved: the image draws as laid out.
    pub(crate) fn new(map: &OutputMap) -> Option<Self> {
        if map.is_identity() {
            return None;
        }
        let n = WARP_CELLS;
        let from = (0..=n)
            .flat_map(|j| (0..=n).map(move |i| [i as f32 / n as f32, j as f32 / n as f32]))
            .map(|uv| map.to_from(uv))
            .collect();
        Some(Self {
            aspect: map.to_aspect(),
            from,
        })
    }

    /// Where grid point `(i, j)` of the current output frame falls in the image's frame.
    #[cfg(test)]
    pub(crate) fn point(&self, i: usize, j: usize) -> [f32; 2] {
        self.from[j * (WARP_CELLS + 1) + i]
    }

    /// Triangles drawing the part `uv` (`[x0, y0, x1, y1]` of the image's frame) of an image
    /// whose current output frame is laid out at `rect` (`[x, y, w, h]`): per vertex, its
    /// position and where it falls in the image's frame. Cells that miss the part are left
    /// out, unless `fill`: the fit layer covers the whole frame, and the shader paints what
    /// the image does not reach white, as a render shows the uncovered frame.
    pub(crate) fn mesh(&self, rect: [f32; 4], uv: [f32; 4], fill: bool) -> Vec<[f32; 4]> {
        let n = WARP_CELLS;
        let at = |i: usize, j: usize| {
            let mut q = self.from[j * (n + 1) + i];
            // A point with no place in the image's frame (past a keystone's horizon) lands
            // far outside it: white when filling.
            if fill && !(q[0].is_finite() && q[1].is_finite()) {
                q = [-1e6, -1e6];
            }
            let (gx, gy) = (i as f32 / n as f32, j as f32 / n as f32);
            [rect[0] + gx * rect[2], rect[1] + gy * rect[3], q[0], q[1]]
        };
        let mut out = Vec::new();
        for j in 0..n {
            for i in 0..n {
                let c = [at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)];
                let (lo, hi) = c.iter().fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), v| {
                    (
                        [lo[0].min(v[2]), lo[1].min(v[3])],
                        [hi[0].max(v[2]), hi[1].max(v[3])],
                    )
                });
                let misses = hi[0] < uv[0] || lo[0] > uv[2] || hi[1] < uv[1] || lo[1] > uv[3];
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
// flags: srgb blend, nearest, opacity (a fade-in), fill (outside `part` is white, not
// dropped: a warped fit layer covers its whole frame).
// part: the image's part of its own frame, [x, y, w, h]; `q` positions are in that frame.
struct U { rect: vec4f, clip: vec4f, fade: vec4<u32>, frame: vec4f, flags: vec4f, part: vec4f }
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var img: texture_2d<f32>;
struct V { @builtin(position) pos: vec4f, @location(0) q: vec2f }
fn clip_pos(p: vec2f) -> vec4f {
    let l = (p - u.frame.xy) / u.frame.zw;
    return vec4f(l.x * 2.0 - 1.0, 1.0 - l.y * 2.0, 0.0, 1.0);
}
// The image over `rect`, as laid out.
@vertex fn vs(@builtin(vertex_index) vi: u32) -> V {
    let c = vec2f(f32(vi & 1u), f32(vi >> 1u));
    return V(clip_pos(u.rect.xy + c * u.rect.zw), u.part.xy + c * u.part.zw);
}
// The image through a warp mesh: each vertex says where it falls in the image's frame.
@vertex fn vs_mesh(@location(0) p: vec2f, @location(1) q: vec2f) -> V {
    return V(clip_pos(p), q);
}
fn dec(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
// One texel (clamped to the edge): encoded values where Rune blends encoded colours, decoded
// to linear light where it blends linear (flags.x 0).
fn texel(p: vec2i, size: vec2i) -> vec3f {
    let c = textureLoad(img, clamp(p, vec2i(0), size - 1), 0).rgb;
    return select(dec(c), c, u.flags.x > 0.5);
}
@fragment fn fs(v: V) -> @location(0) vec4f {
    let uv = (v.q - u.part.xy) / u.part.zw;
    let a = clip_alpha(v.pos.xy + u.frame.xy, u.clip, u.fade);
    if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) {
        if (u.flags.w < 0.5) {
            discard;
        }
        let o = a * u.flags.z;
        return vec4f(o, o, o, o);
    }
    let size = vec2i(textureDimensions(img));
    let p = uv * vec2f(size);
    var rgb: vec3f;
    if (u.flags.y > 0.5) {
        rgb = texel(vec2i(floor(p)), size);
    } else {
        // Bilinear by hand, on decoded texels: filtering in the blend's own light, like
        // Rune's sRGB image atlas, with no sRGB view of the texture.
        let q = p - 0.5;
        let i = vec2i(floor(q));
        let f = q - floor(q);
        let top = mix(texel(i, size), texel(i + vec2i(1, 0), size), f.x);
        let bottom = mix(texel(i + vec2i(0, 1), size), texel(i + vec2i(1, 1), size), f.x);
        rgb = mix(top, bottom, f.y);
    }
    let o = a * u.flags.z;
    return vec4f(rgb * o, o);
}
";

/// Size of the shader's `U`.
const UNIFORM_BYTES: u64 = 96;

/// Draws Rune's frame with the photo images painted at their effect slots, and hands Rune's
/// device to the app ([`State::gpu_arrived`]) whenever it changes.
#[derive(Default)]
pub(crate) struct PhotoCompositor {
    key: Option<DeviceKey>,
    gpu: Option<Gpu>,
    /// The device as handed to the app: marked lost in `release_gpu`, so the engine stops
    /// and `poll` drops everything made on it ([`State::engine_lost`]).
    shared: Option<GpuContext>,
    /// When each fading image ([`ShownImage::fades`]) first showed.
    born: HashMap<u32, Instant>,
}

impl PhotoCompositor {
    /// How far image `mark` has faded in, 0 to 1.
    fn opacity(&self, mark: u32, now: Instant) -> f32 {
        self.born.get(&mark).map_or(1.0, |t| {
            (now.duration_since(*t).as_secs_f32() / FADE_SECS).min(1.0)
        })
    }
}

/// What the compositor made on one device.
struct Gpu {
    layout: wgpu::BindGroupLayout,
    /// Per target format: the quad pipeline and the warp mesh one.
    pipelines: Vec<(wgpu::TextureFormat, [wgpu::RenderPipeline; 2])>,
    /// Per shown mark: its uniform buffer and bind group, made for its texture.
    slots: HashMap<u32, Slot>,
}

struct Slot {
    uniforms: wgpu::Buffer,
    group: wgpu::BindGroup,
    /// The last warp mesh drawn here, kept while the warp and the frame rect stay.
    mesh: Option<SlotMesh>,
}

struct SlotMesh {
    warp: Arc<Warp>,
    frame: [f32; 4],
    vertices: wgpu::Buffer,
    count: u32,
}

impl Gpu {
    fn new(device: &wgpu::Device) -> Self {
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
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
            ],
        });
        Self {
            layout,
            pipelines: Vec::new(),
            slots: HashMap::new(),
        }
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> usize {
        if let Some(i) = self.pipelines.iter().position(|(f, _)| *f == format) {
            return i;
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("photo"),
            source: wgpu::ShaderSource::Wgsl(format!("{CLIP_WGSL}\n{SHADER}").into()),
        });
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
        let make = |entry: &str, buffers: &[Option<wgpu::VertexBufferLayout<'_>>], topology| {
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
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipe = [
            make("vs", &[], wgpu::PrimitiveTopology::TriangleStrip),
            make("vs_mesh", &mesh_buffer, wgpu::PrimitiveTopology::TriangleList),
        ];
        self.pipelines.push((format, pipe));
        self.pipelines.len() - 1
    }

    /// Paints `tex` at `site`. Each mark shows in one slot per frame, so its uniform buffer
    /// is written once before the frame's commands run (queue writes land at the next
    /// submit, ahead of the commands recorded here).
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
        let layout = &self.layout;
        let slot = self.slots.entry(site.mark).or_insert_with(|| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("photo"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let view = tex.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("photo"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            Slot {
                uniforms: buffer,
                group,
                mesh: None,
            }
        });
        let i = site.instance;
        let fit = site.data[1] > 0.5;
        // Through a warp, the whole current output frame's rect: the slot shows the image's
        // part of it as laid out (all of it, or a tile's share).
        let warp = image.warp.as_ref().and_then(|w| {
            let [x, y, sw, sh] = i.rect;
            let [u0, v0, u1, v1] = image.uv;
            let frame = if fit {
                fit_rect(i.rect, w.aspect)
            } else if u1 > u0 && v1 > v0 {
                let (fw, fh) = (sw / (u1 - u0), sh / (v1 - v0));
                [x - u0 * fw, y - v0 * fh, fw, fh]
            } else {
                return None;
            };
            Some((w, frame))
        });
        let mesh = warp.map(|(w, frame)| {
            let cached = slot
                .mesh
                .as_ref()
                .is_some_and(|m| Arc::ptr_eq(&m.warp, w) && m.frame == frame);
            if !cached {
                let mesh = w.mesh(frame, image.uv, fit && image.fills);
                slot.mesh = Some(SlotMesh {
                    warp: w.clone(),
                    frame,
                    vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("photo warp"),
                        contents: bytemuck::cast_slice(&mesh),
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
                    count: mesh.len() as u32,
                });
            }
            let m = slot.mesh.as_ref().expect("set above");
            (m.vertices.clone(), m.count)
        });
        let (rect, part) = match &mesh {
            Some(_) => {
                let [u0, v0, u1, v1] = image.uv;
                (i.rect, [u0, v0, u1 - u0, v1 - v0])
            }
            None if fit => (
                fit_rect(i.rect, tex.width() as f32 / tex.height().max(1) as f32),
                [0.0, 0.0, 1.0, 1.0],
            ),
            None => (i.rect, [0.0, 0.0, 1.0, 1.0]),
        };
        let mut data = [0.0f32; 24];
        data[0..4].copy_from_slice(&rect);
        data[4..8].copy_from_slice(&i.clip);
        for k in 0..4 {
            data[8 + k] = f32::from_bits(i.fade[k]);
        }
        data[12..14].copy_from_slice(&site.origin);
        data[14] = site.size[0] as f32;
        data[15] = site.size[1] as f32;
        data[16] = if site.srgb_blend { 1.0 } else { 0.0 };
        data[17] = site.data[0]; // nearest
        data[18] = opacity;
        data[19] = if fit && image.fills && mesh.is_some() { 1.0 } else { 0.0 }; // fill
        data[20..24].copy_from_slice(&part);
        queue.write_buffer(&slot.uniforms, 0, bytemuck::cast_slice(&data));
        let group = slot.group.clone();
        let p = self.pipeline(device, site.format);
        let [quad, warped] = &self.pipelines[p].1;
        match mesh {
            Some((_, 0)) => {}
            Some((vertices, count)) => {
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

/// The largest rect of `aspect` (width / height) inside `[x, y, w, h]`, centred.
pub(crate) fn fit_rect([x, y, w, h]: [f32; 4], aspect: f32) -> [f32; 4] {
    let (fw, fh) = if w / h.max(1e-6) > aspect {
        (h * aspect, h)
    } else {
        (w, w / aspect.max(1e-6))
    };
    [x + (w - fw) / 2.0, y + (h - fh) / 2.0, fw, fh]
}

impl Compositor<State> for PhotoCompositor {
    fn render(&mut self, f: &mut Frame<'_, State>) {
        let key = f.device_key();
        if self.key != Some(key) {
            self.key = Some(key);
            self.gpu = Some(Gpu::new(f.device));
            let vulkan = f
                .adapter()
                .is_none_or(|a| a.get_info().backend == wgpu::Backend::Vulkan);
            let shared = GpuContext::shared(f.device.clone(), f.queue.clone());
            self.shared = Some(shared.clone());
            f.rt.state
                .gpu_arrived(shared, vulkan || !cfg!(target_os = "android"));
        }
        let shown = shown_images(&f.rt.state);
        let now = Instant::now();
        self.born.retain(|mark, _| shown.contains_key(mark));
        for (mark, image) in &shown {
            if image.fades {
                self.born.entry(*mark).or_insert(now);
            }
        }
        let fades: HashMap<u32, f32> = self
            .born
            .keys()
            .map(|m| (*m, self.opacity(*m, now)))
            .collect();
        let gpu = self.gpu.as_mut().expect("made above");
        // A slot's bind group holds its texture: forget marks that left the stage.
        gpu.slots.retain(|mark, _| shown.contains_key(mark));
        let (device, queue) = (f.device, f.queue);
        let clear = f.rt.clear_color();
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(device, queue, &mut f.rt.text.atlas, &f.rt.instances, f.size);
        let mut seen = HashSet::new();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if let Some(image) = shown.get(&site.mark)
                && seen.insert(site.mark)
            {
                let opacity = fades.get(&site.mark).copied().unwrap_or(1.0);
                gpu.draw(device, queue, pass, site, image, opacity);
            }
        });
    }

    fn animating(&self) -> bool {
        let now = Instant::now();
        self.born.keys().any(|m| self.opacity(*m, now) < 1.0)
    }

    fn release_gpu(&mut self) {
        self.gpu = None;
        self.key = None;
        if let Some(shared) = self.shared.take() {
            shared.mark_lost();
        }
    }
}

/// The view's current geometry and the [`Warp`]s of the records shown under it, cached
/// until the record, the crop view or the photo changes.
#[derive(Default)]
pub(crate) struct ViewGeometry {
    /// `(open generation, edit revision, crop view)` the cache is for.
    key: Option<(u64, u64, Option<crate::stage::CropView>)>,
    /// What the preview renders now ([`State::preview_record`]), shared by every render
    /// made of it ([`State::shared_preview_record`]) so they find one cached [`Placement`].
    rec: Option<Arc<EditRecord>>,
    /// Its output frame's aspect, once known.
    aspect: Option<f32>,
    /// Per shown record: how a render of it lines up with the view now.
    placements: Vec<(Arc<EditRecord>, Placement)>,
}

/// How a render of some record lines up with the view's current geometry.
#[derive(Clone)]
pub(crate) enum Placement {
    /// Exactly: drawn as laid out.
    Same,
    /// Through this warp.
    Warped(Arc<Warp>),
    /// Not at all ([`prism_core::Engine::output_map`] gave up): drawn as laid out, at the
    /// aspect its render had.
    Unknown,
}

impl State {
    fn view_geometry(&self) -> std::cell::RefMut<'_, ViewGeometry> {
        let key = (
            self.open_gen.load(Ordering::SeqCst),
            self.edit_rev,
            crate::stage::crop_view(self),
        );
        let mut g = self.view_geometry.borrow_mut();
        if g.key != Some(key) {
            let rec = self.preview_record().map(Arc::new);
            let aspect = self.engine.as_ref().zip(rec.as_ref()).and_then(|(eng, rec)| {
                let map = eng.output_map(rec, rec).ok().flatten()?;
                Some(map.to_aspect()).filter(|a| a.is_finite() && *a > 0.0)
            });
            *g = ViewGeometry {
                key: Some(key),
                rec,
                aspect,
                placements: Vec::new(),
            };
        }
        g
    }

    /// The output frame aspect (width / height) of what the preview renders now, before
    /// any render of it has landed, when the fit layer can be drawn there: it is a render
    /// that lines up with the view. `None` otherwise (an embedded JPEG, the rough crop, no
    /// engine): the layout then follows the last render ([`State::preview_aspect`]).
    pub(crate) fn view_aspect(&self) -> Option<f32> {
        let placed = self.preview.0.as_ref()?.placed.clone()?;
        if matches!(self.placement(&placed), Placement::Unknown) {
            return None;
        }
        self.view_geometry().aspect
    }

    /// What the preview renders now, as one shared `Arc` per edit (tile jobs use it, so
    /// their renders share one cached placement).
    pub(crate) fn shared_preview_record(&self) -> Option<Arc<EditRecord>> {
        self.view_geometry().rec.clone()
    }

    /// How a render of `placed` lines up with the view's current geometry.
    pub(crate) fn placement(&self, placed: &Arc<EditRecord>) -> Placement {
        let mut g = self.view_geometry();
        if let Some((_, p)) = g.placements.iter().find(|(r, _)| Arc::ptr_eq(r, placed)) {
            return p.clone();
        }
        let p = match (&self.engine, &g.rec) {
            (_, Some(now)) if Arc::ptr_eq(now, placed) || now == placed => Placement::Same,
            (Some(eng), Some(now)) => match eng.output_map(placed, now).ok().flatten() {
                Some(map) => Warp::new(&map).map_or(Placement::Same, |w| Placement::Warped(Arc::new(w))),
                None => Placement::Unknown,
            },
            _ => Placement::Unknown,
        };
        g.placements.push((placed.clone(), p.clone()));
        p
    }

    /// How to draw an image rendered from `placed` where the view's current geometry puts
    /// it; `None` draws it as laid out.
    pub(crate) fn warp_for(&self, placed: &Arc<EditRecord>) -> Option<Arc<Warp>> {
        match self.placement(placed) {
            Placement::Warped(w) => Some(w),
            Placement::Same | Placement::Unknown => None,
        }
    }
}
