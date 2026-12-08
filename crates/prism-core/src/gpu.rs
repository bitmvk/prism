//! GPU context, images, pipeline building and readback.

use crate::util::LockExt;
use crate::geom::Size;
use crate::wgsl::assemble::{Bind, Unit};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt;

/// Total bytes written to GPU textures by `Img::upload` (diagnostic counter; the number
/// only grows, so callers diff it between renders to measure per-render uploads).
#[cfg(feature = "test-util")]
static UPLOADED_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "test-util")]
pub(crate) fn uploaded_bytes() -> u64 {
    UPLOADED_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Bytes per texel of a texture format the engine reads back, or `None` if unsupported.
fn texel_bytes(format: wgpu::TextureFormat) -> Option<u32> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Rgba32Float => 16,
        F::Rgba16Float => 8,
        F::R32Float | F::Rgba8Unorm | F::Bgra8Unorm | F::Rgb10a2Unorm => 4,
        _ => return None,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("no suitable GPU adapter: {0}")]
    Adapter(String),
    #[error("device request failed: {0}")]
    Device(String),
    #[error("GPU poll failed: {0}")]
    Poll(String),
    #[error("GPU validation/runtime error: {0}")]
    Captured(String),
    #[error("GPU device was lost; recreate the engine")]
    Lost,
    #[error("unsupported texture format {0:?}")]
    Format(wgpu::TextureFormat),
}

/// Shared device. The app passes in Rune's device so the viewport needs no copy.
#[derive(Clone, Debug)]
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Set when the device is lost (driver reset); the engine must be recreated.
    lost: Arc<std::sync::atomic::AtomicBool>,
}

impl GpuContext {
    /// Wraps a device. GPU errors outside the engine's error scopes are logged instead of
    /// panicking (wgpu's default), and device loss is recorded (`is_lost`).
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
            eprintln!("prism: uncaptured GPU error: {e}")
        }));
        let flag = lost.clone();
        device.set_device_lost_callback(move |_reason, msg| {
            eprintln!("prism: GPU device lost: {msg}");
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Self {
            device,
            queue,
            lost,
        }
    }

    /// Wraps a device owned by someone else (the UI's): their error and device-lost
    /// callbacks stay in place, and the owner reports loss with [`GpuContext::mark_lost`].
    pub fn shared(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self {
            device,
            queue,
            lost: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Records that the device is gone; every later `with_error_scopes` fails with `Lost`.
    pub fn mark_lost(&self) {
        self.lost.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Runs `f` with validation, out-of-memory and internal error scopes active.
    ///
    /// Any captured GPU error (or a lost device) is returned as a `GpuError` instead of
    /// reaching wgpu's uncaptured-error handler and terminating the process.
    pub fn with_error_scopes<T, E: From<GpuError>>(
        &self,
        f: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let result = f();
        let mut captured = None;
        // Pop in reverse order of creation.
        for (kind, guard) in [
            ("internal", internal),
            ("out-of-memory", oom),
            ("validation", validation),
        ] {
            if let Some(e) = pollster::block_on(guard.pop()) {
                captured.get_or_insert(format!("{kind}: {e}"));
            }
        }
        if let Some(msg) = captured {
            return Err(GpuError::Captured(msg).into());
        }
        if self.is_lost() {
            return Err(GpuError::Lost.into());
        }
        result
    }

    /// Headless device for tests and batch export (honors `WGPU_BACKEND` etc.).
    pub fn headless() -> Result<Self, GpuError> {
        #[allow(unused_mut)]
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        // Prism needs compute + storage textures: on Android only Vulkan provides them
        // reliably (GLES drivers would fail at pipeline creation).
        #[cfg(target_os = "android")]
        {
            desc.backends = wgpu::Backends::VULKAN;
        }
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|e| {
            #[cfg(target_os = "android")]
            {
                GpuError::Adapter(format!("Vulkan required: {e}"))
            }
            #[cfg(not(target_os = "android"))]
            {
                GpuError::Adapter(e.to_string())
            }
        })?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("prism"),
            // Exactly what the adapter supports: always satisfiable (phones often fall short
            // of desktop defaults in some limit), and includes the real max texture size.
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| GpuError::Device(e.to_string()))?;
        Ok(Self::new(device, queue))
    }

    pub fn wait(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }
}

/// One tool instance in a dispatch: what a device loss can be blamed on
/// ([`InFlight::suspects`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GpuSuspect {
    /// The photo whose edit holds the instance.
    pub source: crate::edit::SourceId,
    pub at: crate::edit::InstanceId,
    pub tool: crate::tool::ToolId,
}

/// The dispatches the GPU hasn't finished yet, oldest first, each with the tool instances
/// whose shaders it runs (none for core shaders).
///
/// One queue runs submissions in order, so when the device is lost, the oldest unfinished
/// one is the one that was running: most likely the one that tripped the driver's watchdog.
/// A dispatch leaves the list when wgpu reports its work done
/// (`Queue::on_submitted_work_done`). wgpu notices finished work only when the queue is
/// polled or submitted to, so a dispatch that finished just before the hang but wasn't
/// noticed yet would be blamed instead; in practice the app's frames and the render's
/// later dispatches keep polling during the seconds a hang takes to be detected.
#[derive(Default)]
pub struct InFlight {
    next: std::sync::atomic::AtomicU64,
    pending: Mutex<std::collections::VecDeque<(u64, Arc<[GpuSuspect]>)>>,
}

impl InFlight {
    /// Records a dispatch just submitted to `gpu`'s queue, running `suspects`' shaders.
    pub fn submitted(self: &Arc<Self>, gpu: &GpuContext, suspects: Arc<[GpuSuspect]>) {
        let seq = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.pending.lock_ok().push_back((seq, suspects));
        let (me, lost) = (Arc::downgrade(self), gpu.lost.clone());
        gpu.queue.on_submitted_work_done(move || {
            // A lost device's queue reports everything done when it is dropped; that must
            // not clear the culprit.
            if lost.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(me) = me.upgrade() {
                me.pending.lock_ok().retain(|(s, _)| *s > seq);
            }
        });
    }

    /// Records a dispatch running `suspects` that never finishes, as a hung one would stay
    /// (a test switch: a real hang can't be made on purpose).
    #[cfg(feature = "test-util")]
    pub(crate) fn hang(&self, suspects: Vec<GpuSuspect>) {
        self.pending.lock_ok().push_front((0, suspects.into()));
    }

    /// The tool instances of the oldest dispatch the GPU hasn't finished: after a device
    /// loss, the ones it was running. Empty when nothing was in flight or a core shader was.
    pub fn suspects(&self) -> Vec<GpuSuspect> {
        (self.pending.lock_ok().front())
            .map(|(_, s)| s.to_vec())
            .unwrap_or_default()
    }
}

/// A GPU image (texture + view) at render resolution.
#[derive(Clone, Debug)]
pub struct Img {
    pub tex: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: Size,
}

impl Img {
    pub fn new(gpu: &GpuContext, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.w.max(1),
                height: size.h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        Img { tex, view, size }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.tex.format()
    }

    /// Uploads RGBA f32 data (converted to the image format: rgba32f, rgba16f or r32f).
    pub fn upload(
        gpu: &GpuContext,
        size: Size,
        format: wgpu::TextureFormat,
        data: &[[f32; 4]],
        label: &str,
    ) -> Img {
        let img = Img::new(gpu, size, format, label);
        let bytes: Vec<u8> = match format {
            wgpu::TextureFormat::Rgba32Float => bytemuck::cast_slice(data).to_vec(),
            wgpu::TextureFormat::Rgba16Float => {
                let h: Vec<half::f16> = data
                    .iter()
                    .flatten()
                    .map(|&v| half::f16::from_f32(v))
                    .collect();
                bytemuck::cast_slice(&h).to_vec()
            }
            wgpu::TextureFormat::R32Float => {
                let r: Vec<f32> = data.iter().map(|p| p[0]).collect();
                bytemuck::cast_slice(&r).to_vec()
            }
            f => panic!("upload: unsupported format {f:?}"),
        };
        #[cfg(feature = "test-util")]
        UPLOADED_BYTES.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let bpp = (bytes.len() / (size.w as usize * size.h as usize).max(1)) as u32;
        let row_bytes = (size.w * bpp) as usize;
        let band = chunk_rows(row_bytes as u64);
        let mut y0 = 0;
        while y0 < size.h {
            let rows = band.min(size.h - y0);
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &img.tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &bytes[y0 as usize * row_bytes..(y0 + rows) as usize * row_bytes],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.w * bpp),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: size.w,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
            // Flush each band so staging memory stays bounded.
            gpu.queue.submit([]);
            y0 += rows;
        }
        img
    }

    /// Reads the image back as RGBA f32 (single-channel formats fill R, A = 1).
    pub fn read(&self, gpu: &GpuContext) -> Result<Vec<[f32; 4]>, GpuError> {
        read_texture(gpu, &self.tex)
    }
}

/// Rows per transfer chunk, keeping each staging buffer near `CHUNK_BYTES` (well under
/// the default 256 MB `max_buffer_size`, so full-resolution raws work on every device).
const CHUNK_BYTES: u64 = 32 << 20;

fn chunk_rows(row_bytes: u64) -> u32 {
    (CHUNK_BYTES / row_bytes.max(1)).max(1) as u32
}

/// Reads any rgba8unorm / rgba16f / rgba32f / r32f / rgb10a2 texture back as RGBA f32,
/// in row bands.
pub fn read_texture(gpu: &GpuContext, tex: &wgpu::Texture) -> Result<Vec<[f32; 4]>, GpuError> {
    use wgpu::TextureFormat as F;
    let (w, h) = (tex.width(), tex.height());
    let format = tex.format();
    let bpp = match format {
        F::Rgba32Float => 16,
        F::Rgba16Float => 8,
        F::R32Float | F::Rgba8Unorm | F::Bgra8Unorm | F::Rgb10a2Unorm => 4,
        f => return Err(GpuError::Format(f)),
    };
    let row = (w * bpp).div_ceil(256) * 256;
    let decode = |p: &[u8]| -> [f32; 4] {
        match format {
            F::Rgba32Float => *bytemuck::from_bytes::<[f32; 4]>(p),
            F::Rgba16Float => bytemuck::from_bytes::<[half::f16; 4]>(p).map(|v| v.to_f32()),
            F::R32Float => [*bytemuck::from_bytes::<f32>(p), 0.0, 0.0, 1.0],
            F::Rgba8Unorm => [p[0], p[1], p[2], p[3]].map(|v| v as f32 / 255.0),
            F::Bgra8Unorm => [p[2], p[1], p[0], p[3]].map(|v| v as f32 / 255.0),
            _ => {
                let v = u32::from_le_bytes(p.try_into().unwrap());
                let c = |s: u32, b: u32| ((v >> s) & ((1 << b) - 1)) as f32 / ((1 << b) - 1) as f32;
                [c(0, 10), c(10, 10), c(20, 10), c(30, 2)]
            }
        }
    };
    let mut out = Vec::with_capacity((w * h) as usize);
    let band = chunk_rows(row as u64);
    let mut y0 = 0;
    while y0 < h {
        let rows = band.min(h - y0);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * rows) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        gpu.wait()?;
        {
            let data = slice
                .get_mapped_range()
                .map_err(|e| GpuError::Poll(format!("map: {e:?}")))?;
            for y in 0..rows as usize {
                let r = &data[y * row as usize..y * row as usize + (w * bpp) as usize];
                out.extend(r.chunks_exact(bpp as usize).map(decode));
            }
        }
        buf.unmap();
        y0 += rows;
    }
    Ok(out)
}

/// Reads a texture back as tightly packed raw bytes (row alignment stripped), with no
/// format conversion. Used for the output-bit-depth readback path, which copies the
/// encoded texture's bytes verbatim instead of widening to `[f32; 4]`.
pub fn read_texture_raw(gpu: &GpuContext, tex: &wgpu::Texture) -> Result<Vec<u8>, GpuError> {
    let (w, h) = (tex.width(), tex.height());
    let bpp = texel_bytes(tex.format()).ok_or(GpuError::Format(tex.format()))? as usize;
    let row = (w as usize * bpp).div_ceil(256) * 256;
    let mut out = Vec::with_capacity(w as usize * h as usize * bpp);
    let band = chunk_rows(row as u64);
    let mut y0 = 0;
    while y0 < h {
        let rows = band.min(h - y0);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * rows as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row as u32),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        gpu.wait()?;
        {
            let data = slice
                .get_mapped_range()
                .map_err(|e| GpuError::Poll(format!("map: {e:?}")))?;
            for y in 0..rows as usize {
                let r = &data[y * row..y * row + (w as usize) * bpp];
                out.extend_from_slice(r);
            }
        }
        buf.unmap();
        y0 += rows;
    }
    Ok(out)
}

pub enum Res<'a> {
    Buffer(&'a wgpu::Buffer),
    Tex(&'a wgpu::TextureView),
}

/// Compiled pipeline for a `Unit` plus its bind group layouts.
pub struct Compiled {
    pub pipeline: wgpu::ComputePipeline,
    pub layouts: [wgpu::BindGroupLayout; 3],
    pub workgroup: [u32; 3],
}

fn entry(binding: u32, b: &Bind) -> wgpu::BindGroupLayoutEntry {
    let ty = match b {
        Bind::Uniform => wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        Bind::Texture => wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        Bind::StorageTex(f) => wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: *f,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        Bind::StorageRead => wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    };
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

/// Group 0 (core) layout, shared by every unit.
fn core_layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut e: Vec<_> = [Bind::Uniform, Bind::Texture, Bind::Texture]
        .iter()
        .enumerate()
        .map(|(i, b)| entry(i as u32, b))
        .collect();
    e.push(wgpu::BindGroupLayoutEntry {
        binding: 3,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    });
    e.push(entry(4, &Bind::StorageRead));
    // Probe data (`core_probe_data`): a texture, since storage buffers per stage are scarce
    // on mobile GPUs.
    e.push(entry(5, &Bind::Texture));
    e
}

/// Pipeline cache keyed by shader source (and whether the loop budget is on).
///
/// Shaders reach wgpu as naga IR (`ShaderSource::Naga`, wgpu's `naga-ir` feature): the unit's
/// validated module with its loop budget added ([`Unit::shader`]), so nothing is parsed twice
/// and the budget needs no trip back through WGSL text.
pub struct PipelineCache {
    map: Mutex<HashMap<u64, Arc<Compiled>>>,
    /// Whether tool pipelines get their loop budget. Always on in the app; a test switch
    /// (`Engine::set_loop_budget`) compares renders without it.
    budget: std::sync::atomic::AtomicBool,
}

impl Default for PipelineCache {
    fn default() -> Self {
        Self {
            map: Default::default(),
            budget: true.into(),
        }
    }
}

impl PipelineCache {
    /// Compiled pipelines so far (a diagnostic counter).
    #[cfg(feature = "test-util")]
    pub(crate) fn len(&self) -> usize {
        self.map.lock_ok().len()
    }

    /// Turns the loop budget of tool pipelines built from now on on or off (a test switch).
    #[cfg(feature = "test-util")]
    pub(crate) fn set_budget(&self, on: bool) {
        self.budget.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn get(&self, gpu: &GpuContext, unit: &Unit) -> Arc<Compiled> {
        let budget = self.budget.load(std::sync::atomic::Ordering::Relaxed);
        let key = crate::util::hash_bytes(unit.src.as_bytes()) ^ (budget && unit.budget.is_some()) as u64;
        if let Some(c) = self.map.lock_ok().get(&key) {
            return c.clone();
        }
        let d = &gpu.device;
        let mk = |entries: &[wgpu::BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let g1: Vec<_> = unit
            .g1
            .iter()
            .enumerate()
            .map(|(i, b)| entry(i as u32, b))
            .collect();
        let g2: Vec<_> = unit
            .g2
            .iter()
            .enumerate()
            .map(|(i, b)| entry(i as u32, b))
            .collect();
        let layouts = [mk(&core_layout_entries()), mk(&g1), mk(&g2)];
        let pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
            immediate_size: 0,
        });
        let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&unit.entry),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(unit.shader(budget))),
        });
        let pipeline = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&pl),
            module: &module,
            entry_point: Some(&unit.entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let c = Arc::new(Compiled {
            pipeline,
            layouts,
            workgroup: unit.workgroup,
        });
        self.map.lock_ok().insert(key, c.clone());
        c
    }
}

pub fn uniform(gpu: &GpuContext, bytes: &[u8]) -> wgpu::Buffer {
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        })
}

/// A read-only storage buffer holding `bytes`.
pub fn storage(gpu: &GpuContext, bytes: &[u8]) -> wgpu::Buffer {
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        })
}

pub fn bind_group(
    gpu: &GpuContext,
    layout: &wgpu::BindGroupLayout,
    res: &[Res],
) -> wgpu::BindGroup {
    let entries: Vec<_> = res
        .iter()
        .enumerate()
        .map(|(i, r)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: match r {
                Res::Buffer(b) => b.as_entire_binding(),
                Res::Tex(v) => wgpu::BindingResource::TextureView(v),
            },
        })
        .collect();
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}
