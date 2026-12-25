use crate::cache::Caches;
use crate::edit::{EditRecord, InstanceId};
use crate::exec::Region;
use crate::geom::Size;
use crate::lock::Leaf;
use crate::parallel::fill_rows_in_parallel;
use crate::wgsl::assemble::{Bind, ShaderUnit, ShaderUnitId};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use wgpu::util::DeviceExt;

#[derive(Debug, Default)]
struct GpuCounters {
    textures_created: AtomicU64,
    buffers_created: AtomicU64,
    bind_groups_created: AtomicU64,
    submits: AtomicU64,
    uploaded_payload_bytes: AtomicU64,
    live_texture_bytes: AtomicU64,
    peak_texture_bytes: AtomicU64,
    peak_texture_bytes_on_the_card: AtomicU64,
    released: ReleasedTextures,
}

impl GpuCounters {
    fn count_new_texture(&self, bytes: u64) {
        self.textures_created.fetch_add(1, Ordering::Relaxed);
        let live = self.live_texture_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.peak_texture_bytes.fetch_max(live, Ordering::Relaxed);
        self.peak_texture_bytes_on_the_card
            .fetch_max(live + self.released.bytes_still_held(), Ordering::Relaxed);
    }

    fn count_released_texture(&self, bytes: u64) {
        self.released.bytes.fetch_add(bytes, Ordering::Release);
        self.live_texture_bytes.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
struct ReleasedTextures {
    bytes: AtomicU64,
    bytes_freed: Arc<AtomicU64>,
    held_by: Leaf<std::collections::VecDeque<HeldUntilDone>>,
}

#[derive(Debug)]
struct HeldUntilDone {
    submitted: wgpu::SubmissionIndex,
    bytes_released_so_far: u64,
}

impl ReleasedTextures {
    fn bytes_still_held(&self) -> u64 {
        let freed = self.bytes_freed.load(Ordering::Acquire);
        self.bytes.load(Ordering::Acquire) - freed
    }

    fn take_the_oldest_holder_over(&self, cap: u64) -> Option<wgpu::SubmissionIndex> {
        let mut held_by = self.held_by.lock();
        let freed = self.bytes_freed.load(Ordering::Acquire);
        while (held_by.front()).is_some_and(|oldest| oldest.bytes_released_so_far <= freed) {
            held_by.pop_front();
        }
        let held_before_the_latest = held_by.iter().rev().nth(1)?.bytes_released_so_far - freed;
        (held_before_the_latest > cap)
            .then(|| held_by.pop_front())
            .flatten()
            .map(|oldest| oldest.submitted)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureMemory {
    pub live_bytes: u64,
    pub peak_bytes: u64,
    pub peak_bytes_on_the_card: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuCounts {
    pub textures_created: u64,
    pub buffers_created: u64,
    pub bind_groups_created: u64,
    pub submits: u64,
    pub uploaded_payload_bytes: u64,
}

impl std::ops::Sub for GpuCounts {
    type Output = GpuCounts;
    fn sub(self, before: GpuCounts) -> GpuCounts {
        GpuCounts {
            textures_created: self.textures_created - before.textures_created,
            buffers_created: self.buffers_created - before.buffers_created,
            bind_groups_created: self.bind_groups_created - before.bind_groups_created,
            submits: self.submits - before.submits,
            uploaded_payload_bytes: self.uploaded_payload_bytes - before.uploaded_payload_bytes,
        }
    }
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

#[derive(Debug, Default)]
struct FramesInFlight {
    latest_submit: Option<wgpu::SubmissionIndex>,
    end_of_the_frame_before: Option<wgpu::SubmissionIndex>,
}

#[derive(Debug, Default)]
pub(crate) struct Staging {
    idle_readback: Leaf<Readback>,
    uploads: Leaf<UploadStaging>,
}

impl Staging {
    pub(crate) fn release(&self) {
        *self.idle_readback.lock() = Readback::default();
        *self.uploads.lock() = UploadStaging::default();
    }

    pub(crate) fn keep_one_upload_buffer(&self) {
        self.uploads.lock().copying.truncate(1);
    }

    #[cfg(test)]
    pub(crate) fn uploads_copying(&self) -> usize {
        self.uploads.lock().copying.len()
    }
}

#[derive(Clone, Debug)]
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    device_lost: Arc<std::sync::atomic::AtomicBool>,
    counters: Arc<GpuCounters>,
    frames_in_flight: Arc<Leaf<FramesInFlight>>,
    staging: Arc<Staging>,
    shared_by_every_test_of_the_process: bool,
    pipelines_on_disk: PipelinesOnDisk,
}

#[derive(Clone, Debug, Default)]
struct PipelinesOnDisk {
    cache: Option<wgpu::PipelineCache>,
    compiled_since_saved: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(feature = "test-util")]
fn headless_instance() -> wgpu::Instance {
    #[allow(unused_mut)]
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    #[cfg(target_os = "android")]
    {
        desc.backends = wgpu::Backends::VULKAN;
    }
    wgpu::Instance::new(desc)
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
            frames_in_flight: Arc::default(),
            staging: Arc::default(),
            shared_by_every_test_of_the_process: false,
            pipelines_on_disk: PipelinesOnDisk::default(),
        }
    }

    pub fn keeping_pipelines_in(self, cache: Option<wgpu::PipelineCache>) -> Self {
        let cache =
            cache.filter(|_| (self.device.features()).contains(wgpu::Features::PIPELINE_CACHE));
        Self {
            pipelines_on_disk: PipelinesOnDisk {
                cache,
                ..self.pipelines_on_disk
            },
            ..self
        }
    }

    pub fn keeps_pipelines_on_disk(&self) -> bool {
        self.pipelines_on_disk.cache.is_some()
    }

    pub fn pipelines_compiled_since_last_saved(&self) -> bool {
        (self.pipelines_on_disk.compiled_since_saved)
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    pub(crate) fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipelines_on_disk.cache.as_ref()
    }

    pub(crate) fn note_a_pipeline_compiled(&self) {
        if self.keeps_pipelines_on_disk() {
            (self.pipelines_on_disk.compiled_since_saved)
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn workgroup_barriers_are_cheap(&self) -> bool {
        self.device.adapter_info().device_type != wgpu::DeviceType::Cpu
    }

    pub fn shared(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self {
            device,
            queue,
            device_lost: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            counters: Arc::default(),
            frames_in_flight: Arc::default(),
            staging: Arc::default(),
            shared_by_every_test_of_the_process: false,
            pipelines_on_disk: PipelinesOnDisk::default(),
        }
    }

    pub(crate) fn counted_separately(self) -> Self {
        Self {
            counters: Arc::default(),
            staging: Arc::default(),
            ..self
        }
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn counts(&self) -> GpuCounts {
        let c = &self.counters;
        GpuCounts {
            textures_created: c.textures_created.load(Ordering::Relaxed),
            buffers_created: c.buffers_created.load(Ordering::Relaxed),
            bind_groups_created: c.bind_groups_created.load(Ordering::Relaxed),
            submits: c.submits.load(Ordering::Relaxed),
            uploaded_payload_bytes: c.uploaded_payload_bytes.load(Ordering::Relaxed),
        }
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn texture_memory(&self) -> TextureMemory {
        let c = &self.counters;
        TextureMemory {
            live_bytes: c.live_texture_bytes.load(Ordering::Relaxed),
            peak_bytes: c.peak_texture_bytes.load(Ordering::Relaxed),
            peak_bytes_on_the_card: c.peak_texture_bytes_on_the_card.load(Ordering::Relaxed),
        }
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn restart_peak_texture_bytes(&self) {
        let c = &self.counters;
        let live = c.live_texture_bytes.load(Ordering::Relaxed);
        c.peak_texture_bytes.store(live, Ordering::Relaxed);
        c.peak_texture_bytes_on_the_card
            .store(live + c.released.bytes_still_held(), Ordering::Relaxed);
    }

    pub(crate) fn create_texture(&self, desc: &wgpu::TextureDescriptor) -> GpuTexture {
        let s = desc.size;
        let texel = desc.format.block_copy_size(None).unwrap_or(0) as u64;
        let bytes = s.width as u64 * s.height as u64 * s.depth_or_array_layers as u64 * texel;
        self.counters.count_new_texture(bytes);
        GpuTexture {
            texture: self.device.create_texture(desc),
            bytes,
            counters: self.counters.clone(),
        }
    }

    pub(crate) fn create_buffer(&self, desc: &wgpu::BufferDescriptor) -> wgpu::Buffer {
        self.counters
            .buffers_created
            .fetch_add(1, Ordering::Relaxed);
        self.device.create_buffer(desc)
    }

    pub(crate) fn create_bind_group(&self, desc: &wgpu::BindGroupDescriptor) -> wgpu::BindGroup {
        self.counters
            .bind_groups_created
            .fetch_add(1, Ordering::Relaxed);
        self.device.create_bind_group(desc)
    }

    pub(crate) fn create_buffer_init(
        &self,
        desc: &wgpu::util::BufferInitDescriptor,
    ) -> wgpu::Buffer {
        self.counters
            .buffers_created
            .fetch_add(1, Ordering::Relaxed);
        self.counters
            .uploaded_payload_bytes
            .fetch_add(desc.contents.len() as u64, Ordering::Relaxed);
        self.device.create_buffer_init(desc)
    }

    pub(crate) fn write_texture(
        &self,
        texture: wgpu::TexelCopyTextureInfo<&wgpu::Texture>,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        size: wgpu::Extent3d,
    ) {
        self.counters
            .uploaded_payload_bytes
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.queue.write_texture(texture, data, layout, size);
    }

    fn write_aligned_blocks(&self, buffer: &wgpu::Buffer, blocks: &AlignedBlocks) {
        self.count_uploaded_blocks(blocks);
        self.queue.write_buffer(buffer, 0, &blocks.bytes);
    }

    fn count_uploaded_blocks(&self, blocks: &AlignedBlocks) {
        self.counters
            .uploaded_payload_bytes
            .fetch_add(blocks.payload_bytes as u64, Ordering::Relaxed);
    }

    pub(crate) fn submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(
        &self,
        commands: I,
    ) -> wgpu::SubmissionIndex {
        self.counters.submits.fetch_add(1, Ordering::Relaxed);
        let submitted = self.queue.submit(commands);
        self.frames_in_flight.lock().latest_submit = Some(submitted.clone());
        submitted
    }

    pub(crate) fn hold_released_textures_within(&self, cap: u64) -> Result<(), GpuError> {
        self.free_released_textures_once_the_latest_submit_is_done();
        self.collect_finished_work()?;
        while let Some(oldest) = self.counters.released.take_the_oldest_holder_over(cap) {
            self.wait_for(oldest)?;
        }
        Ok(())
    }

    fn free_released_textures_once_the_latest_submit_is_done(&self) {
        let released = &self.counters.released;
        let bytes_released_so_far = released.bytes.load(Ordering::Acquire);
        let Some(submitted) = self.frames_in_flight.lock().latest_submit.clone() else {
            return;
        };
        {
            let mut held_by = released.held_by.lock();
            let already_held = held_by.back().map_or_else(
                || released.bytes_freed.load(Ordering::Acquire),
                |latest| latest.bytes_released_so_far,
            );
            if bytes_released_so_far <= already_held {
                return;
            }
            held_by.push_back(HeldUntilDone {
                submitted,
                bytes_released_so_far,
            });
        }
        let bytes_freed = released.bytes_freed.clone();
        self.queue.on_submitted_work_done(move || {
            bytes_freed.fetch_max(bytes_released_so_far, Ordering::AcqRel);
        });
    }

    fn collect_finished_work(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::Poll)
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn shared_by_every_test_of_the_process(self) -> Self {
        Self {
            shared_by_every_test_of_the_process: true,
            ..self
        }
    }

    pub fn mark_lost(&self) {
        assert!(
            !self.shared_by_every_test_of_the_process,
            "the GPU every test of the process shares is never lost, or every later test sees it lost: a test that loses its GPU runs on_an_engine_of_its_own, on a GpuContext::headless() of its own"
        );
        self.device_lost
            .store(true, std::sync::atomic::Ordering::SeqCst);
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

    #[cfg(feature = "test-util")]
    pub fn headless() -> Result<Self, GpuError> {
        let adapter = pollster::block_on(headless_instance().request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                apply_limit_buckets: false,
            },
        ))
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
        Self::on_the_adapter(&adapter)
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn headless_on_the_cpu() -> Option<Self> {
        let adapters = headless_instance().enumerate_adapters(wgpu::Backends::all());
        (pollster::block_on(adapters).iter())
            .find(|adapter| adapter.get_info().device_type == wgpu::DeviceType::Cpu)
            .and_then(|adapter| Self::on_the_adapter(adapter).ok())
    }

    #[cfg(feature = "test-util")]
    fn on_the_adapter(adapter: &wgpu::Adapter) -> Result<Self, GpuError> {
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("prism"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| GpuError::Device(e.to_string()))?;
        Ok(Self::new(device, queue))
    }

    fn read_rows(
        &self,
        tex: &wgpu::Texture,
        area: Region,
        row: impl FnMut(usize, &[u8]),
    ) -> Result<(), GpuError> {
        self.read_rows_after(None, tex, area, row)
    }

    fn read_rows_after(
        &self,
        work: Option<&mut Recording>,
        tex: &wgpu::Texture,
        area: Region,
        row: impl FnMut(usize, &[u8]),
    ) -> Result<(), GpuError> {
        let mut readback = std::mem::take(&mut *self.staging.idle_readback.lock());
        readback.rows_after(self, work, tex, area, row)?;
        let every_staging_buffer_is_unmapped = readback;
        *self.staging.idle_readback.lock() = every_staging_buffer_is_unmapped;
        Ok(())
    }

    pub(crate) fn staging(&self) -> &Arc<Staging> {
        &self.staging
    }

    fn mapped_upload_staging(&self, bytes: u64) -> wgpu::Buffer {
        self.copied_upload_staging(bytes).unwrap_or_else(|| {
            self.create_buffer(&wgpu::BufferDescriptor {
                label: Some("upload staging"),
                size: bytes.max(UPLOAD_CHUNK_BYTES),
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            })
        })
    }

    fn copied_upload_staging(&self, bytes: u64) -> Option<wgpu::Buffer> {
        self.device.poll(wgpu::PollType::Poll).ok()?;
        let oldest = (self.staging.uploads.lock()).oldest_if_copied_or_enough_are_copying()?;
        if !oldest.is_mapped_again() {
            self.wait_for(oldest.submitted.clone()).ok()?;
        }
        (oldest.is_mapped_again() && oldest.buffer.size() >= bytes).then_some(oldest.buffer)
    }

    fn copy_staged_rows(&self, staging: wgpu::Buffer, tex: &wgpu::Texture, rows: StagedRows) {
        self.counters
            .uploaded_payload_bytes
            .fetch_add(rows.payload_bytes(), Ordering::Relaxed);
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(rows.padded_row_bytes()),
                    rows_per_image: None,
                },
            },
            rows.destination(tex),
            rows.extent(),
        );
        let mapped_again = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let copied = mapped_again.clone();
        enc.map_buffer_on_submit(&staging, wgpu::MapMode::Write, .., move |mapped| {
            copied.store(mapped.is_ok(), Ordering::Release)
        });
        let submitted = self.submit([enc.finish()]);
        self.staging
            .uploads
            .lock()
            .copying
            .push_back(CopyingStaging {
                buffer: staging,
                submitted,
                mapped_again,
            });
    }

    pub fn wait(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }

    fn wait_for(&self, submitted: wgpu::SubmissionIndex) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: None,
            })
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }

    pub(crate) fn end_frame_keeping_one_in_flight(&self) -> Result<(), GpuError> {
        let the_frame_before = {
            let mut frames = self.frames_in_flight.lock();
            let ended = frames.latest_submit.clone();
            std::mem::replace(&mut frames.end_of_the_frame_before, ended)
        };
        match the_frame_before {
            Some(end) => self.wait_for(end),
            None => self.collect_finished_work(),
        }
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
    pending: Leaf<std::collections::VecDeque<(u64, Arc<[GpuSuspect]>)>>,
}

impl InFlight {
    pub fn submitted(self: &Arc<Self>, gpu: &GpuContext, suspects: Arc<[GpuSuspect]>) {
        let seq = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.pending.lock().push_back((seq, suspects));
        let (me, lost) = (Arc::downgrade(self), gpu.device_lost.clone());
        gpu.queue.on_submitted_work_done(move || {
            if lost.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(me) = me.upgrade() {
                me.pending.lock().retain(|(s, _)| *s > seq);
            }
        });
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn hang(&self, suspects: Vec<GpuSuspect>) {
        self.pending.lock().push_front((0, suspects.into()));
    }

    pub fn suspects(&self) -> Vec<GpuSuspect> {
        (self.pending.lock().front())
            .map(|(_, s)| s.to_vec())
            .unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct GpuTexture {
    texture: wgpu::Texture,
    bytes: u64,
    counters: Arc<GpuCounters>,
}

impl GpuTexture {
    pub(crate) fn handed_to_the_caller(self) -> wgpu::Texture {
        self.texture.clone()
    }
}

impl std::ops::Deref for GpuTexture {
    type Target = wgpu::Texture;
    fn deref(&self) -> &wgpu::Texture {
        &self.texture
    }
}

impl PartialEq for GpuTexture {
    fn eq(&self, other: &Self) -> bool {
        self.texture == other.texture
    }
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        self.counters.count_released_texture(self.bytes);
    }
}

pub(crate) struct LutVolume {
    pub(crate) view: wgpu::TextureView,
    _texture: GpuTexture,
}

impl LutVolume {
    pub(crate) fn new(texture: GpuTexture) -> Self {
        Self {
            view: texture.create_view(&Default::default()),
            _texture: texture,
        }
    }
}

pub(crate) fn srgb_view_of(format: wgpu::TextureFormat) -> &'static [wgpu::TextureFormat] {
    match format {
        wgpu::TextureFormat::Rgba8Unorm => &[wgpu::TextureFormat::Rgba8UnormSrgb],
        _ => &[],
    }
}

#[derive(Clone, Debug)]
pub struct Img {
    tex: Arc<GpuTexture>,
    view: wgpu::TextureView,
    pub size: Size,
}

impl Img {
    pub fn texture(&self) -> &wgpu::Texture {
        &self.tex
    }

    pub(crate) fn same_texture(&self, other: &Img) -> bool {
        self.identity() == other.identity()
    }

    pub fn new(gpu: &GpuContext, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        Self::with_usage(gpu, size, format, usage, label)
    }

    fn with_usage(
        gpu: &GpuContext,
        size: Size,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
        label: &str,
    ) -> Img {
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
            view_formats: srgb_view_of(format),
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

    pub(crate) fn bytes(&self) -> u64 {
        self.tex.bytes
    }

    fn identity(&self) -> usize {
        Arc::as_ptr(&self.tex) as usize
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.tex.format()
    }

    pub(crate) fn upload_pod<T: bytemuck::Pod + Send + Sync>(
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
        img.write(gpu, texels);
        img
    }

    pub(crate) fn upload_read_only(
        gpu: &GpuContext,
        size: Size,
        format: wgpu::TextureFormat,
        texels: &[u8],
        label: &str,
    ) -> Img {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let img = Self::with_usage(gpu, size, format, usage, label);
        img.write(gpu, texels);
        img
    }

    fn write<T: bytemuck::Pod + Send + Sync>(&self, gpu: &GpuContext, texels: &[T]) {
        let row_len = self.elements_per_row::<T>();
        assert!(
            texels.len() >= row_len * self.size.h as usize,
            "an upload fills the whole texture"
        );
        self.fill_rows(gpu, |y, row: &mut [T]| {
            row.copy_from_slice(&texels[y * row_len..][..row_len]);
        });
    }

    fn elements_per_row<T>(&self) -> usize {
        let row_bytes = self.size.w as usize * texel_bytes(self.format()) as usize;
        assert!(
            row_bytes.is_multiple_of(std::mem::size_of::<T>()),
            "whole {} fill a row of {:?} texels",
            std::any::type_name::<T>(),
            self.format()
        );
        row_bytes / std::mem::size_of::<T>()
    }

    pub(crate) fn fill_rows<T: bytemuck::Pod + Send>(
        &self,
        gpu: &GpuContext,
        fill_row: impl Fn(usize, &mut [T]) + Sync,
    ) {
        let row_len = self.elements_per_row::<T>();
        let row_bytes = (row_len * std::mem::size_of::<T>()) as u32;
        let rows_at_once = rows_staged_at_once(UPLOAD_CHUNK_BYTES, padded_row_bytes(row_bytes));
        for first_row in (0..self.size.h).step_by(rows_at_once as usize) {
            if gpu.is_lost() {
                return;
            }
            let band = StagedRows {
                first_row,
                rows: rows_at_once.min(self.size.h - first_row),
                row_bytes,
                texels_per_row: self.size.w,
            };
            let fill_row_of_the_band =
                |row: usize, texels: &mut [T]| fill_row(first_row as usize + row, texels);
            if band.payload_bytes() < UPLOAD_WORTH_ITS_OWN_STAGING_BYTES
                || !self.fill_mapped_band(gpu, band, &fill_row_of_the_band)
            {
                self.fill_queued_band(gpu, band, &fill_row_of_the_band);
            }
        }
    }

    fn fill_mapped_band<T: bytemuck::Pod>(
        &self,
        gpu: &GpuContext,
        band: StagedRows,
        fill_row: &(impl Fn(usize, &mut [T]) + Sync),
    ) -> bool {
        let staging = gpu.mapped_upload_staging(band.staged_bytes());
        let Ok(mut mapped) = (staging.slice(..band.staged_bytes())).get_mapped_range_mut() else {
            return false;
        };
        let row_bytes = band.row_bytes as usize;
        fill_rows_in_parallel(
            &mut mapped,
            band.padded_row_bytes() as usize,
            |y, padded_row| {
                let mut readable_row = vec![T::zeroed(); row_bytes / std::mem::size_of::<T>()];
                fill_row(y, &mut readable_row);
                padded_row[..row_bytes].copy_from_slice(bytemuck::cast_slice(&readable_row));
            },
        );
        drop(mapped);
        staging.unmap();
        gpu.copy_staged_rows(staging, &self.tex, band);
        true
    }

    fn fill_queued_band<T: bytemuck::Pod + Send>(
        &self,
        gpu: &GpuContext,
        band: StagedRows,
        fill_row: &(impl Fn(usize, &mut [T]) + Sync),
    ) {
        let row_len = band.row_bytes as usize / std::mem::size_of::<T>();
        let mut texels = vec![T::zeroed(); row_len * band.rows as usize];
        fill_rows_in_parallel(&mut texels, row_len, fill_row);
        gpu.write_texture(
            band.destination(&self.tex),
            bytemuck::cast_slice(&texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(band.row_bytes),
                rows_per_image: None,
            },
            band.extent(),
        );
    }
}

const UPLOAD_CHUNK_BYTES: u64 = 8 << 20;
const UPLOAD_WORTH_ITS_OWN_STAGING_BYTES: u64 = 512 << 10;
const UPLOADS_COPYING_AT_ONCE: usize = 4;

#[derive(Debug)]
struct CopyingStaging {
    buffer: wgpu::Buffer,
    submitted: wgpu::SubmissionIndex,
    mapped_again: Arc<std::sync::atomic::AtomicBool>,
}

impl CopyingStaging {
    fn is_mapped_again(&self) -> bool {
        self.mapped_again.load(Ordering::Acquire)
    }
}

#[derive(Debug, Default)]
struct UploadStaging {
    copying: std::collections::VecDeque<CopyingStaging>,
}

impl UploadStaging {
    fn oldest_if_copied_or_enough_are_copying(&mut self) -> Option<CopyingStaging> {
        let copied = (self.copying.front()).is_some_and(CopyingStaging::is_mapped_again);
        let enough = self.copying.len() >= UPLOADS_COPYING_AT_ONCE;
        self.copying.pop_front_if(|_| copied || enough)
    }
}

#[derive(Clone, Copy)]
struct StagedRows {
    first_row: u32,
    rows: u32,
    row_bytes: u32,
    texels_per_row: u32,
}

impl StagedRows {
    fn padded_row_bytes(&self) -> u32 {
        padded_row_bytes(self.row_bytes)
    }

    fn payload_bytes(&self) -> u64 {
        self.row_bytes as u64 * self.rows as u64
    }

    fn staged_bytes(&self) -> u64 {
        self.padded_row_bytes() as u64 * self.rows as u64
    }

    fn destination<'t>(
        &self,
        tex: &'t wgpu::Texture,
    ) -> wgpu::TexelCopyTextureInfo<&'t wgpu::Texture> {
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: 0,
                y: self.first_row,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        }
    }

    fn extent(&self) -> wgpu::Extent3d {
        wgpu::Extent3d {
            width: self.texels_per_row,
            height: self.rows,
            depth_or_array_layers: 1,
        }
    }
}

fn padded_row_bytes(row_bytes: u32) -> u32 {
    row_bytes.div_ceil(COPY_ROW_ALIGNMENT) * COPY_ROW_ALIGNMENT
}

#[cfg(target_os = "android")]
const READBACK_CHUNK_BYTES: u64 = 8 << 20;
#[cfg(not(target_os = "android"))]
const READBACK_CHUNK_BYTES: u64 = 32 << 20;

fn rows_staged_at_once(chunk_bytes: u64, row_bytes: u32) -> u32 {
    (chunk_bytes / row_bytes.max(1) as u64).max(1) as u32
}

pub fn texel_bytes(format: wgpu::TextureFormat) -> u32 {
    format
        .block_copy_size(None)
        .unwrap_or_else(|| panic!("{format:?} has one aspect and a fixed texel size"))
}

const COPY_ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

const STAGING_BUFFERS_IN_TURN: usize = 2;

#[derive(Debug, Default)]
struct Readback {
    staging: [Option<wgpu::Buffer>; STAGING_BUFFERS_IN_TURN],
}

#[derive(Clone, Copy)]
struct Band {
    y0: u32,
    rows: u32,
}

struct BandLayout<'t> {
    tex: &'t wgpu::Texture,
    area: Region,
    padded_row: u32,
}

impl BandLayout<'_> {
    fn copy(&self, enc: &mut wgpu::CommandEncoder, band: Band, staging: &wgpu::Buffer) {
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: self.tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: self.area.x as u32,
                    y: self.area.y as u32 + band.y0,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: self.area.w as u32,
                height: band.rows,
                depth_or_array_layers: 1,
            },
        );
    }

    fn bytes(&self, band: Band) -> u64 {
        (self.padded_row * band.rows) as u64
    }
}

impl Readback {
    fn staging(&mut self, gpu: &GpuContext, turn: usize, bytes: u64) -> wgpu::Buffer {
        match &self.staging[turn] {
            Some(b) if b.size() >= bytes => b.clone(),
            _ => {
                let b = gpu.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("readback"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                self.staging[turn] = Some(b.clone());
                b
            }
        }
    }

    fn rows_after(
        &mut self,
        gpu: &GpuContext,
        mut work: Option<&mut Recording>,
        tex: &wgpu::Texture,
        area: Region,
        mut row: impl FnMut(usize, &[u8]),
    ) -> Result<(), GpuError> {
        let (w, h) = (area.w as u32, area.h as u32);
        let row_bytes = w * texel_bytes(tex.format());
        let padded_row = padded_row_bytes(row_bytes);
        let band_rows = rows_staged_at_once(READBACK_CHUNK_BYTES, padded_row).min(h.max(1));
        let layout = BandLayout {
            tex,
            area,
            padded_row,
        };
        let bands: Vec<Band> = (0..h)
            .step_by(band_rows as usize)
            .map(|y0| Band {
                y0,
                rows: band_rows.min(h - y0),
            })
            .collect();
        let turns = bands.len().min(STAGING_BUFFERS_IN_TURN);
        let stagings: Vec<wgpu::Buffer> = (0..turns)
            .map(|turn| self.staging(gpu, turn, (padded_row * band_rows) as u64))
            .collect();
        let mut submit_band = |k: usize| -> wgpu::SubmissionIndex {
            let staging = &stagings[k % turns];
            let map_once_submitted = |enc: &mut wgpu::CommandEncoder| {
                enc.map_buffer_on_submit(
                    staging,
                    wgpu::MapMode::Read,
                    ..layout.bytes(bands[k]),
                    |_| {},
                );
            };
            let submitted = match work.take() {
                Some(work) => {
                    let enc = work.encoder_outside_any_pass();
                    layout.copy(enc, bands[k], staging);
                    map_once_submitted(enc);
                    work.submit_returning_its_index()
                }
                None => {
                    let mut enc = gpu.device.create_command_encoder(&Default::default());
                    layout.copy(&mut enc, bands[k], staging);
                    map_once_submitted(&mut enc);
                    Some(gpu.submit([enc.finish()]))
                }
            };
            submitted.expect("a band copy was recorded and submitted")
        };
        let mut next = bands.first().map(|_| submit_band(0));
        for (k, band) in bands.iter().enumerate() {
            let this = next
                .take()
                .expect("each band is submitted before it is read");
            if k + 1 < bands.len() {
                next = Some(submit_band(k + 1));
            }
            gpu.wait_for(this)?;
            let staging = &stagings[k % turns];
            let slice = staging.slice(..layout.bytes(*band));
            {
                let data = slice
                    .get_mapped_range()
                    .map_err(|e| GpuError::Poll(format!("map: {e:?}")))?;
                for (y, padded) in data.chunks_exact(padded_row as usize).enumerate() {
                    row((band.y0 as usize) + y, &padded[..row_bytes as usize]);
                }
            }
            staging.unmap();
        }
        Ok(())
    }
}

pub(crate) struct Stitcher<P> {
    out: Region,
    px: Vec<P>,
}

impl<P: Copy + Default> Stitcher<P> {
    pub(crate) fn new(out: Region) -> Self {
        let size = out.size();
        Self {
            out,
            px: vec![P::default(); size.w as usize * size.h as usize],
        }
    }

    pub(crate) fn place(
        &mut self,
        work: &mut Recording,
        tex: &wgpu::Texture,
        tex_origin: [i32; 2],
        rect: Region,
        texel: impl Fn(&[u8]) -> P,
    ) -> Result<(), GpuError> {
        let gpu = work.gpu;
        let in_tex = Region::new(
            rect.x - tex_origin[0],
            rect.y - tex_origin[1],
            rect.w,
            rect.h,
        );
        let stride = self.out.size().w as usize;
        let (ox, oy) = (
            (rect.x - self.out.x) as usize,
            (rect.y - self.out.y) as usize,
        );
        let bytes = texel_bytes(tex.format()) as usize;
        let px = &mut self.px;
        gpu.read_rows_after(Some(work), tex, in_tex, |y, row| {
            let dst = &mut px[(oy + y) * stride + ox..][..rect.w as usize];
            dst.iter_mut()
                .zip(row.chunks_exact(bytes))
                .for_each(|(d, b)| *d = texel(b));
        })
    }

    pub(crate) fn finish(self) -> (Size, Vec<P>) {
        (self.out.size(), self.px)
    }
}

pub(crate) struct TileTarget {
    format: wgpu::TextureFormat,
    tex: Option<Arc<GpuTexture>>,
}

impl TileTarget {
    pub(crate) fn new(format: wgpu::TextureFormat) -> Self {
        Self { format, tex: None }
    }

    pub(crate) fn fitting(&mut self, gpu: &GpuContext, size: Size) -> Arc<GpuTexture> {
        match &self.tex {
            Some(t) if t.width() >= size.w && t.height() >= size.h => t.clone(),
            _ => {
                let t = gpu.create_texture(&wgpu::TextureDescriptor {
                    label: Some("tile"),
                    size: wgpu::Extent3d {
                        width: size.w.max(1),
                        height: size.h.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let t = Arc::new(t);
                self.tex = Some(t.clone());
                t
            }
        }
    }
}

pub(crate) type TexelToRgba = fn(&[u8]) -> [f32; 4];

pub(crate) fn rgba_f32(format: wgpu::TextureFormat) -> Result<TexelToRgba, GpuError> {
    use wgpu::TextureFormat as F;
    fn rgb10a2(p: &[u8]) -> [f32; 4] {
        let v = u32::from_le_bytes(p.try_into().expect("an Rgb10a2 texel is four bytes"));
        let c = |s: u32, b: u32| ((v >> s) & ((1 << b) - 1)) as f32 / ((1 << b) - 1) as f32;
        [c(0, 10), c(10, 10), c(20, 10), c(30, 2)]
    }
    Ok(match format {
        F::Rgba32Float => |p| bytemuck::pod_read_unaligned(p),
        F::Rgba16Float => |p| bytemuck::pod_read_unaligned::<[half::f16; 4]>(p).map(|v| v.to_f32()),
        F::R32Float => |p| [bytemuck::pod_read_unaligned(p), 0.0, 0.0, 1.0],
        F::Rgba8Unorm => |p| [p[0], p[1], p[2], p[3]].map(|v| v as f32 / 255.0),
        F::Bgra8Unorm => |p| [p[2], p[1], p[0], p[3]].map(|v| v as f32 / 255.0),
        F::Rgb10a2Unorm => rgb10a2,
        f => return Err(GpuError::Format(f)),
    })
}

fn whole(tex: &wgpu::Texture) -> Region {
    Region::new(0, 0, tex.width() as i32, tex.height() as i32)
}

pub fn read_texture(gpu: &GpuContext, tex: &wgpu::Texture) -> Result<Vec<[f32; 4]>, GpuError> {
    let decode = rgba_f32(tex.format())?;
    let bytes = texel_bytes(tex.format()) as usize;
    let mut out = Vec::with_capacity(tex.width() as usize * tex.height() as usize);
    gpu.read_rows(tex, whole(tex), |_, row| {
        out.extend(row.chunks_exact(bytes).map(decode))
    })?;
    Ok(out)
}

pub fn read_texture_raw(gpu: &GpuContext, tex: &wgpu::Texture) -> Result<Vec<u8>, GpuError> {
    let mut out = Vec::with_capacity(
        tex.width() as usize * tex.height() as usize * texel_bytes(tex.format()) as usize,
    );
    gpu.read_rows(tex, whole(tex), |_, row| out.extend_from_slice(row))?;
    Ok(out)
}

#[derive(Clone, Copy)]
pub(crate) enum Res<'a> {
    Buffer(&'a wgpu::Buffer),
    BufferAt(&'a wgpu::Buffer, BufferRange),
    Ring(&'a wgpu::Buffer, BufferRange),
    Tex(&'a Img),
    Luts(&'a LutVolume),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferRange {
    pub offset: u64,
    pub size: u64,
}

#[derive(PartialEq, Eq)]
enum Bound {
    Buffer(wgpu::Buffer, Option<BufferRange>),
    Ring(wgpu::Buffer, u64),
    Tex(usize),
    Luts(wgpu::TextureView),
}

impl Bound {
    fn of(r: &Res) -> Self {
        match r {
            Res::Buffer(b) => Bound::Buffer((*b).clone(), None),
            Res::BufferAt(b, range) => Bound::Buffer((*b).clone(), Some(*range)),
            Res::Ring(b, range) => Bound::Ring((*b).clone(), range.size),
            Res::Tex(img) => Bound::Tex(img.identity()),
            Res::Luts(luts) => Bound::Luts(luts.view.clone()),
        }
    }
}

impl std::hash::Hash for Bound {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Bound::Buffer(buffer, range) => (buffer.size(), range).hash(state),
            Bound::Ring(buffer, size) => (buffer.size(), size).hash(state),
            Bound::Tex(identity) => identity.hash(state),
            Bound::Luts(_) => {}
        }
    }
}

#[derive(PartialEq, Eq)]
struct GroupKey {
    layout: wgpu::BindGroupLayout,
    bound: Vec<Bound>,
}

impl std::hash::Hash for GroupKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.bound.hash(state);
    }
}

struct ReusedGroup {
    group: wgpu::BindGroup,
    textures: Vec<std::sync::Weak<GpuTexture>>,
    used_by_this_recording: bool,
}

impl ReusedGroup {
    fn textures_alive(&self) -> bool {
        self.textures.iter().all(|t| t.strong_count() > 0)
    }
}

#[derive(Default)]
struct BindGroups(HashMap<GroupKey, ReusedGroup>);

impl BindGroups {
    fn get(
        &mut self,
        gpu: &GpuContext,
        layout: &wgpu::BindGroupLayout,
        res: &[Res],
    ) -> wgpu::BindGroup {
        let key = GroupKey {
            layout: layout.clone(),
            bound: res.iter().map(Bound::of).collect(),
        };
        let fresh = || ReusedGroup {
            group: bind_group(gpu, layout, res),
            textures: res
                .iter()
                .filter_map(|r| match r {
                    Res::Tex(img) => Some(Arc::downgrade(&img.tex)),
                    _ => None,
                })
                .collect(),
            used_by_this_recording: true,
        };
        let entry = self.0.entry(key).or_insert_with(fresh);
        if !entry.textures_alive() {
            *entry = fresh();
        }
        entry.used_by_this_recording = true;
        entry.group.clone()
    }

    fn forget_dead_textures(&mut self) {
        self.0.retain(|_, g| g.textures_alive());
    }

    fn keep_only_what_this_recording_used(&mut self) {
        self.0.retain(|_, g| {
            let used = std::mem::replace(&mut g.used_by_this_recording, false);
            used && g.textures_alive()
        });
    }
}

#[derive(Default)]
pub(crate) struct RecordingKit {
    ring_buffer: Option<wgpu::Buffer>,
    groups: BindGroups,
}

impl RecordingKit {
    pub(crate) fn unbind_dead_textures(&mut self) {
        self.groups.forget_dead_textures();
    }

    #[cfg(test)]
    pub(crate) fn binds_a_dead_texture(&self) -> bool {
        self.groups.0.values().any(|group| !group.textures_alive())
    }
}

const MOST_DYNAMIC_OFFSETS_IN_A_GROUP: usize = 4;

struct DynamicOffsets {
    offsets: [u32; MOST_DYNAMIC_OFFSETS_IN_A_GROUP],
    len: usize,
}

impl DynamicOffsets {
    fn of(res: &[Res]) -> Self {
        let mut out = Self {
            offsets: [0; MOST_DYNAMIC_OFFSETS_IN_A_GROUP],
            len: 0,
        };
        for r in res {
            if let Res::Ring(_, range) = r {
                assert!(
                    out.len < MOST_DYNAMIC_OFFSETS_IN_A_GROUP,
                    "a bind group holds at most {MOST_DYNAMIC_OFFSETS_IN_A_GROUP} ring uniforms"
                );
                out.offsets[out.len] = u32::try_from(range.offset)
                    .expect("a ring offset fits the dynamic offset type");
                out.len += 1;
            }
        }
        out
    }

    fn as_slice(&self) -> &[u32] {
        &self.offsets[..self.len]
    }
}

pub(crate) struct AlignedBlocks {
    bytes: Vec<u8>,
    payload_bytes: usize,
    align: usize,
}

impl AlignedBlocks {
    pub(crate) fn for_uniforms_on(gpu: &GpuContext) -> Self {
        Self::aligned_to(gpu.device.limits().min_uniform_buffer_offset_alignment as usize)
    }

    fn aligned_to(align: usize) -> Self {
        Self {
            bytes: Vec::new(),
            payload_bytes: 0,
            align,
        }
    }

    pub(crate) fn push(&mut self, block: &[u8]) -> BufferRange {
        let offset = self.bytes.len().next_multiple_of(self.align);
        self.bytes.resize(offset, 0);
        self.bytes.extend_from_slice(block);
        self.payload_bytes += block.len();
        BufferRange {
            offset: offset as u64,
            size: block.len() as u64,
        }
    }

    fn len_after(&self, block_lens: &[usize]) -> usize {
        block_lens.iter().fold(self.bytes.len(), |end, len| {
            end.next_multiple_of(self.align) + len
        })
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.payload_bytes = 0;
    }
}

struct UniformRing {
    buffer: Option<wgpu::Buffer>,
    staged: AlignedBlocks,
}

impl UniformRing {
    const BYTES: u64 = 256 << 10;

    fn on(gpu: &GpuContext, buffer: Option<wgpu::Buffer>) -> Self {
        Self {
            buffer,
            staged: AlignedBlocks::for_uniforms_on(gpu),
        }
    }

    fn fits(&self, stagings: &[usize]) -> bool {
        self.staged.len_after(stagings) as u64 <= Self::BYTES
    }

    fn stage(&mut self, gpu: &GpuContext, bytes: &[u8]) -> (wgpu::Buffer, BufferRange) {
        assert!(
            self.fits(&[bytes.len()]),
            "the ring is written out before it overflows"
        );
        let range = self.staged.push(bytes);
        let buffer = self.buffer.get_or_insert_with(|| {
            gpu.create_buffer(&wgpu::BufferDescriptor {
                label: Some("uniform ring"),
                size: Self::BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        (buffer.clone(), range)
    }

    fn write_out(&mut self, gpu: &GpuContext) {
        if let Some(buffer) = &self.buffer
            && !self.staged.bytes.is_empty()
        {
            gpu.write_aligned_blocks(buffer, &self.staged);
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
        Bind::RingUniform => wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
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
        Bind::StorageTexReadWrite(f) => wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::ReadWrite,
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

type RegistryShaders = std::collections::HashSet<crate::wgsl::assemble::ToolShaders>;

struct CachedPipeline {
    compiled_once: Arc<std::sync::OnceLock<Arc<Compiled>>>,
    made_from: Vec<crate::wgsl::assemble::ToolShaders>,
}

const ARM_VENDOR_ID: u32 = 0x13B5;

fn is_arm_mali_vulkan(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan
        && (info.vendor == ARM_VENDOR_ID
            || info.name.contains("Mali")
            || info.name.contains("Immortalis"))
}

pub fn create_shader_module_from_wgsl(device: &wgpu::Device, wgsl: &str) -> wgpu::ShaderModule {
    let module = naga::front::wgsl::parse_str(wgsl)
        .unwrap_or_else(|e| panic!("a built-in shader parses: {}", e.emit_to_string(wgsl)));
    create_shader_module(device, &module)
}

pub fn create_shader_module(device: &wgpu::Device, module: &naga::Module) -> wgpu::ShaderModule {
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(module)
    .unwrap_or_else(|e| panic!("a shader Prism assembled validates: {e:?}"));
    create_validated_shader_module(device, module, &info)
}

fn create_validated_shader_module(
    device: &wgpu::Device,
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
) -> wgpu::ShaderModule {
    let checked = if cfg!(target_os = "android") && is_arm_mali_vulkan(&device.adapter_info()) {
        naga::proc::BoundsCheckPolicy::Unchecked
    } else {
        naga::proc::BoundsCheckPolicy::Restrict
    };
    let options = naga::back::spv::Options {
        lang_version: (1, 3),
        flags: naga::back::spv::WriterFlags::LABEL_VARYINGS,
        bounds_check_policies: naga::proc::BoundsCheckPolicies {
            index: checked,
            buffer: checked,
            image_load: checked,
            binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
        },
        ..Default::default()
    };
    let spirv = naga::back::spv::write_vec(module, info, &options, None)
        .unwrap_or_else(|e| panic!("a valid shader has a SPIR-V form: {e}"));
    device.create_shader_spv(&spirv)
}

pub struct PipelineCache {
    map: Leaf<HashMap<(ShaderUnitId, bool), CachedPipeline>>,
    registries: Leaf<Vec<std::sync::Weak<RegistryShaders>>>,
    loop_budget_on: std::sync::atomic::AtomicBool,
}

impl Default for PipelineCache {
    fn default() -> Self {
        Self {
            map: Default::default(),
            registries: Default::default(),
            loop_budget_on: true.into(),
        }
    }
}

pub(crate) struct ServedPipelines {
    cache: Arc<PipelineCache>,
    registry: Option<Arc<RegistryShaders>>,
}

impl ServedPipelines {
    pub(crate) fn new(cache: Arc<PipelineCache>, registry: &crate::Registry) -> Self {
        let registry = Arc::new(registry.every_tools_shaders());
        cache.registries.lock().push(Arc::downgrade(&registry));
        cache.forget_units_in_no_live_registry();
        Self {
            cache,
            registry: Some(registry),
        }
    }

    pub(crate) fn cache(&self) -> &Arc<PipelineCache> {
        &self.cache
    }
}

impl std::ops::Deref for ServedPipelines {
    type Target = PipelineCache;

    fn deref(&self) -> &PipelineCache {
        &self.cache
    }
}

impl Drop for ServedPipelines {
    fn drop(&mut self) {
        drop(self.registry.take());
        self.cache.forget_units_in_no_live_registry();
    }
}

impl PipelineCache {
    fn forget_units_in_no_live_registry(&self) {
        let live: Vec<Arc<RegistryShaders>> = {
            let mut registries = self.registries.lock();
            registries.retain(|r| r.strong_count() > 0);
            registries
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect()
        };
        let in_a_live_registry =
            |t: &crate::wgsl::assemble::ToolShaders| live.iter().any(|r| r.contains(t));
        self.map
            .lock()
            .retain(|_, p| p.made_from.iter().all(in_a_live_registry));
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn len(&self) -> usize {
        (self.map.lock().values())
            .filter(|p| p.compiled_once.get().is_some())
            .count()
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn set_loop_budget(&self, on: bool) {
        self.loop_budget_on
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn get(&self, gpu: &GpuContext, unit: &ShaderUnit) -> Arc<Compiled> {
        let budget = self
            .loop_budget_on
            .load(std::sync::atomic::Ordering::Relaxed);
        let key = (unit.id.clone(), budget && unit.budget.is_some());
        let compiled_once = self
            .map
            .lock()
            .entry(key)
            .or_insert_with(|| CachedPipeline {
                compiled_once: Arc::default(),
                made_from: unit.made_from.clone(),
            })
            .compiled_once
            .clone();
        compiled_once
            .get_or_init(|| Arc::new(compile(gpu, unit, budget)))
            .clone()
    }
}

fn compile(gpu: &GpuContext, unit: &ShaderUnit, loop_budget: bool) -> Compiled {
    let device = &gpu.device;
    let layout_of = |entries: &[wgpu::BindGroupLayoutEntry]| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries,
        })
    };
    let entries_of = |binds: &[Bind]| -> Vec<wgpu::BindGroupLayoutEntry> {
        (binds.iter().enumerate())
            .map(|(i, b)| entry(i as u32, b))
            .collect()
    };
    let layouts = [
        layout_of(&core_group0_layout_entries()),
        layout_of(&entries_of(&unit.g1)),
        layout_of(&entries_of(&unit.g2)),
    ];
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
        immediate_size: 0,
    });
    let module = match unit.validated(loop_budget) {
        Some(validated) => {
            create_validated_shader_module(device, &validated.module, &validated.info)
        }
        None => create_shader_module(device, &unit.shader(loop_budget)),
    };
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some(&unit.entry),
        compilation_options: Default::default(),
        cache: gpu.pipeline_cache(),
    });
    gpu.note_a_pipeline_compiled();
    Compiled {
        pipeline,
        layouts,
        workgroup: unit.workgroup,
    }
}

pub(crate) fn uniform_blocks(gpu: &GpuContext, blocks: &AlignedBlocks) -> wgpu::Buffer {
    gpu.counters.buffers_created.fetch_add(1, Ordering::Relaxed);
    gpu.count_uploaded_blocks(blocks);
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &blocks.bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        })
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

fn bind_group(gpu: &GpuContext, layout: &wgpu::BindGroupLayout, res: &[Res]) -> wgpu::BindGroup {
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
                Res::Ring(b, range) => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: b,
                    offset: 0,
                    size: std::num::NonZeroU64::new(range.size),
                }),
                Res::Tex(img) => wgpu::BindingResource::TextureView(&img.view),
                Res::Luts(luts) => wgpu::BindingResource::TextureView(&luts.view),
            },
        })
        .collect();
    gpu.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

#[derive(Default)]
pub(crate) struct ScratchPool {
    free: std::collections::VecDeque<Img>,
    free_bytes: u64,
    lent_bytes: u64,
    budget: u64,
}

impl ScratchPool {
    pub(crate) fn new(budget: u64) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    pub(crate) fn take(&mut self, size: Size, format: wgpu::TextureFormat) -> Option<Img> {
        let at = (self.free.iter()).position(|i| i.size == size && i.format() == format)?;
        let img = self.free.remove(at)?;
        self.free_bytes -= img.bytes();
        self.lent_bytes += img.bytes();
        Some(img)
    }

    pub(crate) fn lend_new(&mut self, img: &Img) {
        self.lent_bytes += img.bytes();
        self.trim();
    }

    pub(crate) fn give(&mut self, img: Img) {
        self.lent_bytes -= img.bytes();
        self.free_bytes += img.bytes();
        self.free.push_back(img);
        self.trim();
    }

    pub(crate) fn kept_elsewhere(&mut self, img: &Img) {
        self.lent_bytes -= img.bytes();
    }

    pub(crate) fn set_budget(&mut self, bytes: u64) {
        self.budget = bytes;
        self.trim();
    }

    pub(crate) fn trim(&mut self) {
        while self.free_bytes + self.lent_bytes > self.budget {
            let Some(oldest) = self.free.pop_front() else {
                break;
            };
            self.free_bytes -= oldest.bytes();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.free.clear();
        self.free_bytes = 0;
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.free_bytes
    }
}

pub const ENCODER_RETAINS_AT_MOST: u64 = 128 << 20;

pub(crate) struct Recording<'a> {
    gpu: &'a GpuContext,
    pool: &'a Caches,
    in_flight: &'a Arc<InFlight>,
    rec: &'a EditRecord,
    compute_pass: Option<wgpu::ComputePass<'static>>,
    encoder: Option<wgpu::CommandEncoder>,
    ring: UniformRing,
    reused_groups: BindGroups,
    retained: HashMap<usize, Img>,
    retained_targets: Vec<wgpu::Texture>,
    retained_lent_bytes: u64,
    lent: Vec<Img>,
    lent_identities: std::collections::HashSet<usize>,
    tools: Vec<InstanceId>,
    latest_of_its_submits: Option<wgpu::SubmissionIndex>,
}

impl<'a> Recording<'a> {
    pub(crate) fn new(
        gpu: &'a GpuContext,
        pool: &'a Caches,
        in_flight: &'a Arc<InFlight>,
        rec: &'a EditRecord,
    ) -> Self {
        let RecordingKit {
            ring_buffer,
            mut groups,
        } = pool.take_recording_kit();
        groups.forget_dead_textures();
        Self {
            gpu,
            pool,
            in_flight,
            rec,
            compute_pass: None,
            encoder: None,
            ring: UniformRing::on(gpu, ring_buffer),
            reused_groups: groups,
            retained: HashMap::new(),
            retained_targets: Vec::new(),
            retained_lent_bytes: 0,
            lent: Vec::new(),
            lent_identities: std::collections::HashSet::new(),
            tools: Vec::new(),
            latest_of_its_submits: None,
        }
    }

    fn keep_lent(&mut self, img: Img) {
        self.lent_identities.insert(img.identity());
        self.lent.push(img);
    }

    pub(crate) fn lend(&mut self, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        match self.pool.scratch_texture(size, format) {
            Some(img) => {
                self.keep_lent(img.clone());
                img
            }
            None => self.lend_zeroed(size, format, label),
        }
    }

    pub(crate) fn lend_zeroed(
        &mut self,
        size: Size,
        format: wgpu::TextureFormat,
        label: &str,
    ) -> Img {
        let img = Img::new(self.gpu, size, format, label);
        self.pool.lend_new_scratch(&img);
        self.keep_lent(img.clone());
        img
    }

    pub(crate) fn reserve(&mut self, stagings: &[usize]) {
        if !self.ring.fits(stagings) {
            self.submit();
        }
    }

    pub(crate) fn stage(&mut self, bytes: &[u8]) -> (wgpu::Buffer, BufferRange) {
        self.ring.stage(self.gpu, bytes)
    }

    pub(crate) fn compute(
        &mut self,
        compiled: &Compiled,
        [g0, g1, g2]: [&[Res]; 3],
        workgroups: [u32; 2],
        tools: impl IntoIterator<Item = InstanceId>,
    ) {
        let res = [g0, g1, g2];
        let groups: [wgpu::BindGroup; 3] =
            std::array::from_fn(|i| self.group(&compiled.layouts[i], res[i]));
        self.tools.extend(tools);
        let pass = self.compute_pass();
        pass.set_pipeline(&compiled.pipeline);
        for (i, (g, res)) in groups.iter().zip(res).enumerate() {
            pass.set_bind_group(i as u32, g, DynamicOffsets::of(res).as_slice());
        }
        pass.dispatch_workgroups(workgroups[0], workgroups[1], 1);
        self.passed();
    }

    fn compute_pass(&mut self) -> &mut wgpu::ComputePass<'static> {
        if self.compute_pass.is_none() {
            let pass = self
                .encoder()
                .begin_compute_pass(&Default::default())
                .forget_lifetime();
            self.compute_pass = Some(pass);
        }
        self.compute_pass
            .as_mut()
            .expect("the compute pass was just begun")
    }

    fn encoder_outside_any_pass(&mut self) -> &mut wgpu::CommandEncoder {
        drop(self.compute_pass.take());
        self.encoder()
    }

    pub(crate) fn draw(
        &mut self,
        pipeline: &wgpu::RenderPipeline,
        layouts: &[wgpu::BindGroupLayout; 2],
        [g0, g1]: [&[Res]; 2],
        (target, target_view): (&wgpu::Texture, &wgpu::TextureView),
        scissor: Region,
    ) {
        self.retained_targets.push(target.clone());
        let res = [g0, g1];
        let groups = [self.group(&layouts[0], g0), self.group(&layouts[1], g1)];
        {
            let mut pass =
                self.encoder_outside_any_pass()
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("encode"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
            pass.set_pipeline(pipeline);
            pass.set_scissor_rect(
                scissor.x as u32,
                scissor.y as u32,
                scissor.w as u32,
                scissor.h as u32,
            );
            for (i, (g, res)) in groups.iter().zip(res).enumerate() {
                pass.set_bind_group(i as u32, g, DynamicOffsets::of(res).as_slice());
            }
            pass.draw(0..3, 0..1);
        }
        self.passed();
    }

    pub(crate) fn copy(&mut self, from: &Img, to: &Img, at: [i32; 2]) {
        self.retain(from);
        self.retain(to);
        self.encoder_outside_any_pass().copy_texture_to_texture(
            from.tex.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: at[0] as u32,
                    y: at[1] as u32,
                    z: 0,
                },
                ..to.tex.as_image_copy()
            },
            from.tex.size(),
        );
        self.passed();
    }

    pub(crate) fn copy_part(&mut self, from: &Img, at: [i32; 2], to: &Img) {
        self.retain(from);
        self.retain(to);
        self.encoder_outside_any_pass().copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: at[0] as u32,
                    y: at[1] as u32,
                    z: 0,
                },
                ..from.tex.as_image_copy()
            },
            to.tex.as_image_copy(),
            to.tex.size(),
        );
        self.passed();
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn fill_with(&mut self, img: &Img, marker: f32) {
        let extent = img.tex.size();
        let texels = (extent.width * extent.height) as usize;
        let (texel, channels) = match img.tex.format() {
            wgpu::TextureFormat::R32Float => (marker.to_le_bytes().to_vec(), 1),
            wgpu::TextureFormat::Rgba32Float => (marker.to_le_bytes().to_vec(), 4),
            wgpu::TextureFormat::Rgba16Float => {
                (half::f16::from_f32(marker).to_le_bytes().to_vec(), 4)
            }
            other => panic!("a marker fills float textures, not {other:?}"),
        };
        let texel_bytes = (texel.len() * channels) as u32;
        let source = Img::new(self.gpu, img.size, img.tex.format(), "marker");
        self.gpu.queue.write_texture(
            source.tex.as_image_copy(),
            &texel.repeat(channels * texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(texel_bytes * extent.width),
                rows_per_image: None,
            },
            extent,
        );
        self.copy(&source, img, [0, 0]);
    }

    pub(crate) fn submit(&mut self) {
        self.submit_returning_its_index();
    }

    pub(crate) fn submit_and_wait_for_its_own_work(&mut self) -> Result<(), GpuError> {
        self.submit();
        match self.latest_of_its_submits.clone() {
            Some(latest) => self.gpu.wait_for(latest),
            None => Ok(()),
        }
    }

    fn submit_returning_its_index(&mut self) -> Option<wgpu::SubmissionIndex> {
        drop(self.compute_pass.take());
        let submitted = self.encoder.take().map(|enc| {
            self.ring.write_out(self.gpu);
            let submitted = self.gpu.submit([enc.finish()]);
            let suspects = self.suspects();
            self.in_flight.submitted(self.gpu, suspects);
            self.latest_of_its_submits = Some(submitted.clone());
            submitted
        });
        self.retained.clear();
        self.retained_targets.clear();
        self.retained_lent_bytes = 0;
        self.recycle_lent();
        self.reused_groups.forget_dead_textures();
        let _a_lost_gpu_is_reported_when_the_frame_ends = self
            .gpu
            .hold_released_textures_within(self.bytes_one_submit_retains_at_most());
        submitted
    }

    fn bytes_one_submit_retains_at_most(&self) -> u64 {
        self.pool
            .share(crate::cache::Store::Scratch)
            .min(ENCODER_RETAINS_AT_MOST)
    }

    fn passed(&mut self) {
        if self.retained_lent_bytes > self.bytes_one_submit_retains_at_most() {
            self.submit();
        }
    }

    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        let device = &self.gpu.device;
        self.encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()))
    }

    fn retain(&mut self, img: &Img) {
        if let std::collections::hash_map::Entry::Vacant(v) = self.retained.entry(img.identity()) {
            if self.lent_identities.contains(&img.identity()) {
                self.retained_lent_bytes += img.bytes();
            }
            v.insert(img.clone());
        }
    }

    fn retain_all(&mut self, res: &[Res]) {
        for r in res {
            if let Res::Tex(img) = r {
                self.retain(img);
            }
        }
    }

    fn group(&mut self, layout: &wgpu::BindGroupLayout, res: &[Res]) -> wgpu::BindGroup {
        self.retain_all(res);
        self.reused_groups.get(self.gpu, layout, res)
    }

    fn recycle_lent(&mut self) {
        assert!(
            self.encoder.is_none(),
            "only textures no unsubmitted work reads go back to the pool"
        );
        let (free, held): (Vec<Img>, Vec<Img>) = std::mem::take(&mut self.lent)
            .into_iter()
            .partition(Img::only_holder_is_the_caller);
        for img in free {
            self.lent_identities.remove(&img.identity());
            self.pool.return_scratch(img);
        }
        self.lent = held;
    }

    fn suspects(&mut self) -> Arc<[GpuSuspect]> {
        let mut ids = std::mem::take(&mut self.tools);
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter_map(|id| self.suspect(id)).collect()
    }

    fn suspect(&self, id: InstanceId) -> Option<GpuSuspect> {
        let rec = self.rec;
        let raw = rec
            .raw()
            .into_iter()
            .flat_map(|r| r.tools.iter().chain([&r.demosaic]));
        let inst = raw.chain(rec.find(id)).find(|i| i.id() == id)?;
        Some(GpuSuspect {
            source: rec.source().id.clone(),
            at: inst.id(),
            tool: inst.tool().clone(),
        })
    }
}

impl Drop for Recording<'_> {
    fn drop(&mut self) {
        self.submit();
        self.lent_identities.clear();
        for img in self.lent.drain(..) {
            self.pool.scratch_kept_elsewhere(&img);
        }
        let mut groups = std::mem::take(&mut self.reused_groups);
        groups.keep_only_what_this_recording_used();
        self.pool.give_back_recording_kit(RecordingKit {
            ring_buffer: self.ring.buffer.take(),
            groups,
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[should_panic(expected = "on_an_engine_of_its_own")]
    fn marking_the_gpu_every_test_shares_lost_panics_naming_on_an_engine_of_its_own() {
        crate::testing::gpu().mark_lost();
    }

    use super::*;
    use crate::edit::{SourceId, SourceRef};

    const SIDE: Size = Size::new(4, 4);
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

    fn filled(gpu: &GpuContext, value: f32) -> Img {
        Img::upload_pod(gpu, SIDE, FORMAT, &[value; 16], "filled")
    }

    #[test]
    fn reading_textures_one_after_another_reuses_the_staging_buffer_until_it_is_released() {
        let gpu = crate::testing::gpu().counted_separately();
        let (first, second) = (filled(&gpu, 0.25), filled(&gpu, 0.75));
        let before = gpu.counts().buffers_created;
        let created = || gpu.counts().buffers_created - before;
        for _ in 0..3 {
            for (img, value) in [(&first, 0.25), (&second, 0.75)] {
                let texels = read_texture(&gpu, img.texture()).unwrap();
                assert!(texels.iter().all(|t| t[0] == value), "{texels:?}");
            }
        }
        assert_eq!(created(), 1);
        gpu.staging.release();
        read_texture_raw(&gpu, first.texture()).unwrap();
        assert_eq!(created(), 2, "a released staging buffer is gone");
    }

    #[test]
    fn uploads_larger_than_all_their_staging_buffers_keep_every_row_and_reuse_the_buffers() {
        const WIDTH_THAT_NEEDS_PADDED_ROWS: u32 = 1023;
        const HEIGHT: u32 = 5000;
        let size = Size::new(WIDTH_THAT_NEEDS_PADDED_ROWS, HEIGHT);
        let gpu = crate::testing::gpu().counted_separately();
        let texel = |x: usize, y: usize| (y * size.w as usize + x) as f32;
        let uploads = 3;
        for _ in 0..uploads {
            let img = Img::new(&gpu, size, FORMAT, "rows");
            img.fill_rows(&gpu, |y, row: &mut [f32]| {
                (row.iter_mut().enumerate()).for_each(|(x, t)| *t = texel(x, y));
            });
            let read = read_texture(&gpu, img.texture()).unwrap();
            let wrong = (read.iter().enumerate()).find(|(i, t)| t[0] != *i as f32);
            assert_eq!(wrong, None);
        }
        let staged = gpu.counts().uploaded_payload_bytes;
        assert_eq!(staged, uploads * size.w as u64 * size.h as u64 * 4);
        let bytes_the_buffers_hold = UPLOADS_COPYING_AT_ONCE as u64 * UPLOAD_CHUNK_BYTES;
        assert!(staged > bytes_the_buffers_hold);
        assert!((1..=UPLOADS_COPYING_AT_ONCE).contains(&gpu.staging.uploads_copying()));
    }

    fn upload_one_staged_band(gpu: &GpuContext) {
        const SIDE_OF_A_BAND_WORTH_STAGING: u32 = 1024;
        let size = Size::new(SIDE_OF_A_BAND_WORTH_STAGING, SIDE_OF_A_BAND_WORTH_STAGING);
        let img = Img::new(gpu, size, FORMAT, "one band");
        img.fill_rows(gpu, |_, row: &mut [f32]| row.fill(0.5));
    }

    #[test]
    fn uploads_further_apart_than_a_copy_takes_share_one_staging_buffer() {
        let gpu = crate::testing::gpu().counted_separately();
        for _ in 0..UPLOADS_COPYING_AT_ONCE {
            upload_one_staged_band(&gpu);
            gpu.wait().unwrap();
        }
        assert_eq!(gpu.counts().buffers_created, 1);
        assert_eq!(gpu.counts().submits, UPLOADS_COPYING_AT_ONCE as u64);
    }

    #[test]
    fn an_upload_reads_no_more_rows_once_the_gpu_is_lost() {
        const ROWS: u32 = 4096;
        const TEXELS_PER_ROW: u32 = 4096;
        let gpu = GpuContext::headless().unwrap();
        let img = Img::new(&gpu, Size::new(TEXELS_PER_ROW, ROWS), FORMAT, "rows");
        let rows_read = AtomicU64::new(0);
        img.fill_rows(&gpu, |_, _: &mut [f32]| {
            gpu.mark_lost();
            rows_read.fetch_add(1, Ordering::Relaxed);
        });
        let rows_of_the_first_band = UPLOAD_CHUNK_BYTES / (TEXELS_PER_ROW as u64 * 4);
        assert_eq!(rows_read.into_inner(), rows_of_the_first_band);
    }

    #[test]
    fn threads_that_miss_the_same_pipeline_together_share_one_compilation() {
        const THREADS: usize = 8;
        let gpu = crate::testing::gpu();
        let pipelines = PipelineCache::default();
        let unit = crate::internal::Internal::WbScale.unit();
        let all_ready = std::sync::Barrier::new(THREADS);
        let compiled: Vec<Arc<Compiled>> = std::thread::scope(|s| {
            let threads: Vec<_> = (0..THREADS)
                .map(|_| {
                    s.spawn(|| {
                        all_ready.wait();
                        pipelines.get(&gpu, &unit)
                    })
                })
                .collect();
            (threads.into_iter())
                .map(|t| t.join().expect("a compiling thread does not panic"))
                .collect()
        });
        assert!(compiled.iter().all(|c| Arc::ptr_eq(c, &compiled[0])));
        assert_eq!(pipelines.len(), 1);
    }

    #[test]
    fn aligned_blocks_count_the_same_payload_at_every_alignment() {
        for align in [16, 64, 256] {
            let mut blocks = AlignedBlocks::aligned_to(align);
            let ranges = [48, 80, 16].map(|len| blocks.push(&vec![1; len]));
            assert!(ranges.iter().all(|r| r.offset % align as u64 == 0));
            assert_eq!(blocks.payload_bytes, 48 + 80 + 16, "aligned to {align}");
        }
    }

    #[test]
    fn a_dispatch_reserves_its_parameters_and_globals_together() {
        let gpu = crate::testing::gpu();
        let align = gpu.device.limits().min_uniform_buffer_offset_alignment as usize;
        let mut ring = UniformRing::on(&gpu, None);
        let room = UniformRing::BYTES as usize;
        let (params, globals) = (align / 2, align);
        ring.stage(&gpu, &vec![0; room - 2 * align + 1]);
        assert!(ring.fits(&[params]), "the parameters alone still fit");
        assert!(ring.fits(&[globals]), "the globals alone still fit");
        assert!(
            !ring.fits(&[params, globals]),
            "both do not, once each starts on an aligned offset"
        );
    }

    #[test]
    fn only_textures_lent_from_the_pool_count_toward_what_an_encoder_retains() {
        let gpu = crate::testing::gpu();
        let pool = Caches::new(crate::cache::PHONE_CACHE_TOTAL);
        let in_flight = Arc::new(InFlight::default());
        let rec = EditRecord::new(SourceRef {
            id: SourceId("retained".into()),
            content_hash: 0,
        });
        let mut work = Recording::new(&gpu, &pool, &in_flight, &rec);
        let (kept_by_a_cache, also_kept) = (filled(&gpu, 0.25), filled(&gpu, 0.75));
        work.copy(&kept_by_a_cache, &also_kept, [0, 0]);
        assert_eq!(
            work.retained_lent_bytes, 0,
            "a submit cannot free textures a cache keeps"
        );
        let lent = work.lend(SIDE, FORMAT, "lent");
        work.copy(&kept_by_a_cache, &lent, [0, 0]);
        assert_eq!(
            work.retained_lent_bytes,
            lent.bytes(),
            "a lent texture goes back to the pool at the submit"
        );
    }

    #[test]
    fn a_texture_another_recording_still_reads_does_not_go_back_to_the_pool() {
        let gpu = crate::testing::gpu();
        let pool = Caches::new(crate::cache::PHONE_CACHE_TOTAL);
        let in_flight = Arc::new(InFlight::default());
        let rec = EditRecord::new(SourceRef {
            id: SourceId("pool".into()),
            content_hash: 0,
        });
        let mut a = Recording::new(&gpu, &pool, &in_flight, &rec);
        let mut b = Recording::new(&gpu, &pool, &in_flight, &rec);
        let (wanted, overwrite) = (filled(&gpu, 0.25), filled(&gpu, 0.75));

        let shared = a.lend(SIDE, FORMAT, "shared");
        a.copy(&wanted, &shared, [0, 0]);
        let held_by_a_cache = shared.clone();
        drop(shared);
        a.submit();

        let read_by_b = b.lend_zeroed(SIDE, FORMAT, "read by b");
        let hit = held_by_a_cache.clone();
        b.copy(&hit, &read_by_b, [0, 0]);
        drop(hit);
        drop(held_by_a_cache);

        a.submit();
        let reused = a.lend(SIDE, FORMAT, "reused");
        a.copy(&overwrite, &reused, [0, 0]);
        a.submit();
        b.submit();

        let read = read_texture(&gpu, &read_by_b.tex).unwrap();
        assert!(
            read.iter().all(|t| t[0] == 0.25),
            "b reads what was there when it recorded its pass: {read:?}"
        );
    }

    #[test]
    fn arm_mali_vulkan_detection_matches_only_mali_and_immortalis_on_vulkan() {
        let info = |name: &str, vendor: u32, backend: wgpu::Backend| wgpu::AdapterInfo {
            name: name.into(),
            vendor,
            device: 0,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 4,
            subgroup_max_size: 16,
            transient_saves_memory: Some(false),
        };
        assert!(is_arm_mali_vulkan(&info(
            "Mali-G57 MC2",
            ARM_VENDOR_ID,
            wgpu::Backend::Vulkan
        )));
        assert!(is_arm_mali_vulkan(&info(
            "Immortalis-G715",
            0,
            wgpu::Backend::Vulkan
        )));
        assert!(!is_arm_mali_vulkan(&info(
            "Mali-G57 MC2",
            ARM_VENDOR_ID,
            wgpu::Backend::Gl
        )));
        assert!(!is_arm_mali_vulkan(&info(
            "Adreno (TM) 740",
            0x5143,
            wgpu::Backend::Vulkan
        )));
    }
}
