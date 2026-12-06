//! Photo images on the GPU, drawn by Rune at `El::effect` slots.
//!
//! Prism's engine renders with Rune's own wgpu device ([`PhotoCompositor`] hands it over on
//! the first frame), so a render lands in a texture that Rune samples in place: no readback,
//! CPU copy or upload on the way to the screen. A [`GpuImage`] is such a texture plus the
//! effect mark its element carries ([`GpuImage::paint`]); the compositor finds the images the
//! view shows ([`shown_images`]) and paints each at its slot, clipped and transformed like
//! any element.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use prism_core::GpuContext;
use prism_core::engine::display_texture;
use prism_core::Size;
use rune::compose::{Compositor, DeviceKey, Frame};
use rune::render::{CLIP_WGSL, EffectSite};
use rune::{El, ImageFilter};

use crate::state::State;

/// A photo image on the GPU (RGBA8, display-encoded), or nothing. Cheap to clone: clones
/// share the texture.
#[derive(Clone, Default)]
pub(crate) struct GpuImage(Option<Arc<Shown>>);

struct Shown {
    /// The `El::effect` mark of every element showing this texture.
    mark: u32,
    tex: wgpu::Texture,
    gpu: GpuContext,
}

/// Effect marks for photo images; 0 is Rune's "no mark".
static NEXT_MARK: AtomicU32 = AtomicU32::new(1);

impl GpuImage {
    pub(crate) fn new() -> Self {
        Self(None)
    }

    /// Shows `tex`, a [`display_texture`] made on `gpu`'s device.
    pub(crate) fn of(gpu: &GpuContext, tex: wgpu::Texture) -> Self {
        Self(Some(Arc::new(Shown {
            mark: NEXT_MARK.fetch_add(1, Ordering::Relaxed),
            tex,
            gpu: gpu.clone(),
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
        Self::of(gpu, tex)
    }

    /// A copy of the `[x0, y0, x1, y1]` texel rectangle, made on the GPU.
    pub(crate) fn crop(&self, rect: [u32; 4]) -> Self {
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
        Self::of(&s.gpu, tex)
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

/// Every image the stage can show, by mark: the fit preview, the held original and the
/// cached pyramid tiles. A mark the view doesn't use is simply never drawn.
pub(crate) fn shown_images(s: &State) -> HashMap<u32, wgpu::Texture> {
    let mut out = HashMap::new();
    let mut add = |img: &GpuImage| {
        if let Some(sh) = &img.0 {
            out.insert(sh.mark, sh.tex.clone());
        }
    };
    add(&s.preview);
    if let Some(o) = &s.original_fit {
        add(&o.pixels);
    }
    for tile in s.tile_cache.tiles() {
        add(&tile.pixels);
    }
    out
}

const SHADER: &str = "
struct U { rect: vec4f, clip: vec4f, fade: vec4<u32>, frame: vec4f, flags: vec4f }
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var img: texture_2d<f32>;
struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@builtin(vertex_index) vi: u32) -> V {
    let c = vec2f(f32(vi & 1u), f32(vi >> 1u));
    let l = (u.rect.xy + c * u.rect.zw - u.frame.xy) / u.frame.zw;
    return V(vec4f(l.x * 2.0 - 1.0, 1.0 - l.y * 2.0, 0.0, 1.0), c);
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
    let a = clip_alpha(v.pos.xy + u.frame.xy, u.clip, u.fade);
    let size = vec2i(textureDimensions(img));
    let p = v.uv * vec2f(size);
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
    return vec4f(rgb * a, a);
}
";

/// Size of the shader's `U`.
const UNIFORM_BYTES: u64 = 80;

/// Draws Rune's frame with the photo images painted at their effect slots, and hands Rune's
/// device to the app ([`State::gpu_arrived`]) whenever it changes.
#[derive(Default)]
pub(crate) struct PhotoCompositor {
    key: Option<DeviceKey>,
    gpu: Option<Gpu>,
    /// The device as handed to the app: marked lost in `release_gpu`, so the engine stops
    /// and `poll` drops everything made on it ([`State::engine_lost`]).
    shared: Option<GpuContext>,
}

/// What the compositor made on one device.
struct Gpu {
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// Per shown mark: its uniform buffer and bind group, made for its texture.
    slots: HashMap<u32, (wgpu::Buffer, wgpu::BindGroup)>,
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
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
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
        });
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
        tex: &wgpu::Texture,
    ) {
        let layout = &self.layout;
        let (buffer, group) = self.slots.entry(site.mark).or_insert_with(|| {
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
            (buffer, group)
        });
        let i = site.instance;
        let mut rect = i.rect;
        if site.data[1] > 0.5 {
            rect = fit_rect(rect, (tex.width(), tex.height()));
        }
        let mut data = [0.0f32; 20];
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
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&data));
        let group = group.clone();
        let p = self.pipeline(device, site.format);
        pass.set_pipeline(&self.pipelines[p].1);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// The largest rect of `size`'s aspect inside `[x, y, w, h]`, centred.
pub(crate) fn fit_rect([x, y, w, h]: [f32; 4], size: (u32, u32)) -> [f32; 4] {
    let aspect = size.0 as f32 / size.1.max(1) as f32;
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
        let gpu = self.gpu.as_mut().expect("made above");
        // A slot's bind group holds its texture: forget marks that left the stage.
        gpu.slots.retain(|mark, _| shown.contains_key(mark));
        let (device, queue) = (f.device, f.queue);
        let clear = f.rt.clear_color();
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(device, queue, &mut f.rt.text.atlas, &f.rt.instances, f.size);
        let mut seen = HashSet::new();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if let Some(tex) = shown.get(&site.mark)
                && seen.insert(site.mark)
            {
                gpu.draw(device, queue, pass, site, tex);
            }
        });
    }

    fn release_gpu(&mut self) {
        self.gpu = None;
        self.key = None;
        if let Some(shared) = self.shared.take() {
            shared.mark_lost();
        }
    }
}
