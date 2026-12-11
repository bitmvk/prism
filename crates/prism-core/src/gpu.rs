use crate::util::LockExt;
use crate::geom::Size;
use crate::wgsl::assemble::{Bind, Unit, UnitId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt;

#[derive(Debug, Default)]
struct GpuCounters {
    textures_created: AtomicU64,
    buffers_created: AtomicU64,
    submits: AtomicU64,
    uploaded_bytes: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuCounts {
    pub textures_created: u64,
    pub buffers_created: u64,
    pub submits: u64,
    pub uploaded_bytes: u64,
}

impl std::ops::Sub for GpuCounts {
    type Output = GpuCounts;
    fn sub(self, before: GpuCounts) -> GpuCounts {
        GpuCounts {
            textures_created: self.textures_created - before.textures_created,
            buffers_created: self.buffers_created - before.buffers_created,
            submits: self.submits - before.submits,
            uploaded_bytes: self.uploaded_bytes - before.uploaded_bytes,
        }
    }
}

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

#[derive(Clone, Debug)]
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    device_lost: Arc<std::sync::atomic::AtomicBool>,
    counters: Arc<GpuCounters>,
}

impl GpuContext {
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
            device_lost: lost,
            counters: Arc::default(),
        }
    }

    pub fn shared(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self {
            device,
            queue,
            device_lost: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            counters: Arc::default(),
        }
    }

    pub(crate) fn counted_separately(self) -> Self {
        Self {
            counters: Arc::default(),
            ..self
        }
    }

    pub(crate) fn counts(&self) -> GpuCounts {
        let c = &self.counters;
        GpuCounts {
            textures_created: c.textures_created.load(Ordering::Relaxed),
            buffers_created: c.buffers_created.load(Ordering::Relaxed),
            submits: c.submits.load(Ordering::Relaxed),
            uploaded_bytes: c.uploaded_bytes.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn create_texture(&self, desc: &wgpu::TextureDescriptor) -> wgpu::Texture {
        self.counters.textures_created.fetch_add(1, Ordering::Relaxed);
        self.device.create_texture(desc)
    }

    pub(crate) fn create_buffer(&self, desc: &wgpu::BufferDescriptor) -> wgpu::Buffer {
        self.counters.buffers_created.fetch_add(1, Ordering::Relaxed);
        self.device.create_buffer(desc)
    }

    pub(crate) fn create_buffer_init(&self, desc: &wgpu::util::BufferInitDescriptor) -> wgpu::Buffer {
        self.counters.buffers_created.fetch_add(1, Ordering::Relaxed);
        self.counters.uploaded_bytes.fetch_add(desc.contents.len() as u64, Ordering::Relaxed);
        self.device.create_buffer_init(desc)
    }

    pub(crate) fn write_texture(
        &self,
        texture: wgpu::TexelCopyTextureInfo,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        size: wgpu::Extent3d,
    ) {
        self.counters.uploaded_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.queue.write_texture(texture, data, layout, size);
    }

    pub(crate) fn write_buffer(&self, buffer: &wgpu::Buffer, offset: u64, data: &[u8]) {
        self.counters.uploaded_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.queue.write_buffer(buffer, offset, data);
    }

    pub(crate) fn submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(&self, commands: I) {
        self.counters.submits.fetch_add(1, Ordering::Relaxed);
        self.queue.submit(commands);
    }

    pub fn mark_lost(&self) {
        self.device_lost.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn with_error_scopes<T, E: From<GpuError>>(
        &self,
        f: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let result = f();
        let mut captured = None;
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

    pub fn headless() -> Result<Self, GpuError> {
        #[allow(unused_mut)]
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GpuSuspect {
    pub source: crate::edit::SourceId,
    pub at: crate::edit::InstanceId,
    pub tool: crate::tool::ToolId,
}

#[derive(Default)]
pub struct InFlight {
    next: std::sync::atomic::AtomicU64,
    pending: Mutex<std::collections::VecDeque<(u64, Arc<[GpuSuspect]>)>>,
}

impl InFlight {
    pub fn submitted(self: &Arc<Self>, gpu: &GpuContext, suspects: Arc<[GpuSuspect]>) {
        let seq = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.pending.lock_ok().push_back((seq, suspects));
        let (me, lost) = (Arc::downgrade(self), gpu.device_lost.clone());
        gpu.queue.on_submitted_work_done(move || {
            if lost.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(me) = me.upgrade() {
                me.pending.lock_ok().retain(|(s, _)| *s > seq);
            }
        });
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn hang(&self, suspects: Vec<GpuSuspect>) {
        self.pending.lock_ok().push_front((0, suspects.into()));
    }

    pub fn suspects(&self) -> Vec<GpuSuspect> {
        (self.pending.lock_ok().front())
            .map(|(_, s)| s.to_vec())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct Img {
    pub tex: Arc<wgpu::Texture>,
    pub view: wgpu::TextureView,
    pub size: Size,
}

impl Img {
    pub fn new(gpu: &GpuContext, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        Self::with_usage(gpu, size, format, usage, label)
    }

    fn with_usage(gpu: &GpuContext, size: Size, format: wgpu::TextureFormat, usage: wgpu::TextureUsages, label: &str) -> Img {
        let tex = gpu.create_texture(&wgpu::TextureDescriptor {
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
            usage,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        Img {
            tex: Arc::new(tex),
            view,
            size,
        }
    }

    pub(crate) fn only_holder_is_the_caller(&self) -> bool {
        Arc::strong_count(&self.tex) == 1
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.tex.format()
    }

    pub fn upload(
        gpu: &GpuContext,
        size: Size,
        format: wgpu::TextureFormat,
        data: &[[f32; 4]],
        label: &str,
    ) -> Img {
        let img = Img::new(gpu, size, format, label);
        match format {
            wgpu::TextureFormat::Rgba32Float => img.write(gpu, bytemuck::cast_slice(data)),
            wgpu::TextureFormat::Rgba16Float => {
                let h: Vec<half::f16> = data
                    .iter()
                    .flatten()
                    .map(|&v| half::f16::from_f32(v))
                    .collect();
                img.write(gpu, bytemuck::cast_slice(&h));
            }
            wgpu::TextureFormat::R32Float => {
                let r: Vec<f32> = data.iter().map(|p| p[0]).collect();
                img.write(gpu, bytemuck::cast_slice(&r));
            }
            f => panic!("upload: unsupported format {f:?}"),
        }
        img
    }

    pub(crate) fn upload_pod<T: bytemuck::Pod>(
        gpu: &GpuContext,
        size: Size,
        format: wgpu::TextureFormat,
        texels: &[T],
        label: &str,
    ) -> Img {
        assert_eq!(
            format.block_copy_size(None),
            Some(std::mem::size_of::<T>() as u32),
            "one {} per {format:?} texel",
            std::any::type_name::<T>()
        );
        let img = Img::new(gpu, size, format, label);
        img.write(gpu, bytemuck::cast_slice(texels));
        img
    }

    pub(crate) fn upload_read_only(gpu: &GpuContext, size: Size, format: wgpu::TextureFormat, texels: &[u8], label: &str) -> Img {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let img = Self::with_usage(gpu, size, format, usage, label);
        img.write(gpu, texels);
        img
    }

    fn write(&self, gpu: &GpuContext, bytes: &[u8]) {
        let size = self.size;
        let bpp = self
            .format()
            .block_copy_size(None)
            .expect("uploaded textures have one aspect and a fixed texel size");
        assert_eq!(
            bytes.len(),
            (size.w * size.h * bpp) as usize,
            "an upload fills the whole texture"
        );
        let row_bytes = (size.w * bpp) as usize;
        let band = chunk_rows(row_bytes as u64);
        let mut y0 = 0;
        while y0 < size.h {
            let rows = band.min(size.h - y0);
            gpu.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.tex,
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
            y0 += rows;
            let more_bands_to_stage = y0 < size.h;
            if more_bands_to_stage {
                gpu.submit([]);
            }
        }
    }

    pub fn read(&self, gpu: &GpuContext) -> Result<Vec<[f32; 4]>, GpuError> {
        read_texture(gpu, &self.tex)
    }
}

const STAGING_CHUNK_BYTES: u64 = 32 << 20;

fn chunk_rows(row_bytes: u64) -> u32 {
    (STAGING_CHUNK_BYTES / row_bytes.max(1)).max(1) as u32
}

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
        let buf = gpu.create_buffer(&wgpu::BufferDescriptor {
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
        gpu.submit([enc.finish()]);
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

pub fn read_texture_raw(gpu: &GpuContext, tex: &wgpu::Texture) -> Result<Vec<u8>, GpuError> {
    let (w, h) = (tex.width(), tex.height());
    let bpp = texel_bytes(tex.format()).ok_or(GpuError::Format(tex.format()))? as usize;
    let row = (w as usize * bpp).div_ceil(256) * 256;
    let mut out = Vec::with_capacity(w as usize * h as usize * bpp);
    let band = chunk_rows(row as u64);
    let mut y0 = 0;
    while y0 < h {
        let rows = band.min(h - y0);
        let buf = gpu.create_buffer(&wgpu::BufferDescriptor {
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
        gpu.submit([enc.finish()]);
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
    BufferAt(&'a wgpu::Buffer, BufferRange),
    Tex(&'a wgpu::TextureView),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferRange {
    pub offset: u64,
    pub size: u64,
}

#[derive(PartialEq, Eq, Hash)]
enum HeldRes {
    Buffer(wgpu::Buffer, Option<BufferRange>),
    Tex(wgpu::TextureView),
}

impl HeldRes {
    fn of(r: &Res) -> Self {
        match r {
            Res::Buffer(b) => HeldRes::Buffer((*b).clone(), None),
            Res::BufferAt(b, range) => HeldRes::Buffer((*b).clone(), Some(*range)),
            Res::Tex(v) => HeldRes::Tex((*v).clone()),
        }
    }
}

#[derive(Default)]
pub(crate) struct BindGroups(HashMap<(wgpu::BindGroupLayout, Vec<HeldRes>), wgpu::BindGroup>);

impl BindGroups {
    pub(crate) fn get(&mut self, gpu: &GpuContext, layout: &wgpu::BindGroupLayout, res: &[Res]) -> wgpu::BindGroup {
        let key = (layout.clone(), res.iter().map(HeldRes::of).collect());
        self.0.entry(key).or_insert_with(|| bind_group(gpu, layout, res)).clone()
    }
}

pub(crate) struct UniformRing {
    buffer: Option<wgpu::Buffer>,
    staged: Vec<u8>,
}

impl UniformRing {
    const BYTES: u64 = 256 << 10;

    pub(crate) fn new() -> Self {
        Self {
            buffer: None,
            staged: Vec::new(),
        }
    }

    pub(crate) fn fits(&self, gpu: &GpuContext, bytes: &[u8]) -> bool {
        (self.aligned_len(gpu) + bytes.len()) as u64 <= Self::BYTES
    }

    fn aligned_len(&self, gpu: &GpuContext) -> usize {
        let align = gpu.device.limits().min_uniform_buffer_offset_alignment as usize;
        self.staged.len().div_ceil(align) * align
    }

    pub(crate) fn stage(&mut self, gpu: &GpuContext, bytes: &[u8]) -> (wgpu::Buffer, BufferRange) {
        assert!(self.fits(gpu, bytes), "the ring is written out before it overflows");
        let offset = self.aligned_len(gpu);
        self.staged.resize(offset, 0);
        self.staged.extend_from_slice(bytes);
        let buffer = self.buffer.get_or_insert_with(|| {
            gpu.create_buffer(&wgpu::BufferDescriptor {
                label: Some("uniform ring"),
                size: Self::BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let range = BufferRange {
            offset: offset as u64,
            size: bytes.len() as u64,
        };
        (buffer.clone(), range)
    }

    pub(crate) fn write_out(&mut self, gpu: &GpuContext) {
        if let Some(buffer) = &self.buffer
            && !self.staged.is_empty()
        {
            gpu.write_buffer(buffer, 0, &self.staged);
        }
        self.staged.clear();
    }
}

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

pub(crate) fn core_group0_layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    (crate::wgsl::globals::CoreBinding::ALL.iter())
        .map(|b| b.layout_entry())
        .collect()
}

pub struct PipelineCache {
    map: Mutex<HashMap<(UnitId, bool), Arc<Compiled>>>,
    loop_budget_on: std::sync::atomic::AtomicBool,
}

impl Default for PipelineCache {
    fn default() -> Self {
        Self {
            map: Default::default(),
            loop_budget_on: true.into(),
        }
    }
}

impl PipelineCache {
    #[cfg(feature = "test-util")]
    pub(crate) fn len(&self) -> usize {
        self.map.lock_ok().len()
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn set_loop_budget(&self, on: bool) {
        self.loop_budget_on.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn get(&self, gpu: &GpuContext, unit: &Unit) -> Arc<Compiled> {
        let budget = self.loop_budget_on.load(std::sync::atomic::Ordering::Relaxed);
        let key = (unit.id, budget && unit.budget.is_some());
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
        let layouts = [mk(&core_group0_layout_entries()), mk(&g1), mk(&g2)];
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
    gpu.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        })
}

pub fn storage(gpu: &GpuContext, bytes: &[u8]) -> wgpu::Buffer {
    gpu.create_buffer_init(&wgpu::util::BufferInitDescriptor {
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
                Res::BufferAt(b, range) => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: b,
                    offset: range.offset,
                    size: std::num::NonZeroU64::new(range.size),
                }),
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

#[derive(Default)]
pub(crate) struct ScratchPool {
    free: std::collections::VecDeque<Img>,
    bytes: u64,
    budget: u64,
}

impl ScratchPool {
    pub(crate) fn new(budget: u64) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    fn bytes_of(img: &Img) -> u64 {
        let texel = img.format().block_copy_size(None).unwrap_or(0) as u64;
        img.size.w as u64 * img.size.h as u64 * texel
    }

    pub(crate) fn take(&mut self, size: Size, format: wgpu::TextureFormat) -> Option<Img> {
        let at = (self.free.iter()).position(|i| i.size == size && i.format() == format)?;
        let img = self.free.remove(at)?;
        self.bytes -= Self::bytes_of(&img);
        Some(img)
    }

    pub(crate) fn give(&mut self, img: Img) {
        self.bytes += Self::bytes_of(&img);
        self.free.push_back(img);
        self.trim();
    }

    pub(crate) fn set_budget(&mut self, bytes: u64) {
        self.budget = bytes;
        self.trim();
    }

    pub(crate) fn trim(&mut self) {
        while self.bytes > self.budget {
            let Some(oldest) = self.free.pop_front() else {
                break;
            };
            self.bytes -= Self::bytes_of(&oldest);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.free.clear();
        self.bytes = 0;
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}
