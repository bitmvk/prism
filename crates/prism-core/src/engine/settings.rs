use super::*;

impl Engine {
    pub fn set_max_tile(&self, px: u32) {
        self.max_tile
            .store(px.max(2 * crate::exec::ALIGN as u32), Ordering::Relaxed);
    }

    pub fn max_tile(&self) -> u32 {
        self.max_tile.load(Ordering::Relaxed)
    }

    pub fn set_preferred_tile(&self, px: u32) {
        self.preferred_tile
            .store(px.max(2 * crate::exec::ALIGN as u32), Ordering::Relaxed);
    }

    pub fn preferred_tile(&self) -> u32 {
        self.preferred_tile.load(Ordering::Relaxed)
    }

    pub fn set_max_megapixels(&self, mp: u32) {
        self.max_megapixels.store(mp, Ordering::Relaxed);
    }

    pub fn max_megapixels(&self) -> u32 {
        self.max_megapixels.load(Ordering::Relaxed)
    }

    pub fn set_cache_budget(&self, total: u64) {
        self.caches.set_total(total);
    }

    pub fn trim_caches(&self) {
        self.caches.release_idle();
        self.gpu.staging().release();
    }

    #[cfg(feature = "test-util")]
    pub fn cache_bytes(&self) -> u64 {
        self.caches.frame_stats().1
    }

    #[cfg(feature = "test-util")]
    pub fn upload_bytes(&self) -> u64 {
        self.caches.upload_stats().1
    }

    #[cfg(feature = "test-util")]
    pub fn set_proxy_enabled(&self, enabled: bool) {
        self.proxy_enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn proxy_enabled(&self) -> bool {
        self.proxy_enabled.load(Ordering::Relaxed)
    }

    #[cfg(feature = "test-util")]
    pub fn debug_stats(&self) -> DebugStats {
        let (cache_entries, cache_bytes) = self.caches.frame_stats();
        let (upload_entries, upload_bytes) = self.caches.upload_stats();
        let units = self.units.lock().len();
        let pipelines = self.pipelines.len();
        DebugStats {
            cache_entries,
            cache_bytes,
            mask_layer_bytes: self.caches.bytes(crate::cache::Store::MaskLayers),
            upload_entries,
            upload_bytes,
            upload_share: self.caches.share(crate::cache::Store::Uploads),
            proxy_bytes: self.caches.bytes(crate::cache::Store::Proxies),
            proxy_builds: self.proxy_builds.load(Ordering::Relaxed),
            direct_develops: self.direct_develops.load(Ordering::Relaxed),
            probe_inputs: self.probe_inputs.load(Ordering::Relaxed),
            range_inputs: self.range_inputs.load(Ordering::Relaxed),
            tiles_run: self.tiles_run.load(Ordering::Relaxed),
            halos_dropped: self.halos_dropped.load(Ordering::Relaxed),
            range_masks: self.range_masks.load(Ordering::Relaxed),
            range_full_resolution_keys: self.range_full_resolution_keys.load(Ordering::Relaxed),
            blob_uploads: self.blob_uploads.load(Ordering::Relaxed),
            source_bins: self.source_bins.load(Ordering::Relaxed),
            units,
            pipelines,
            gpu: self.gpu.counts(),
            textures: self.gpu.texture_memory(),
        }
    }

    #[cfg(feature = "test-util")]
    pub fn restart_texture_peak(&self) {
        self.gpu.restart_peak_texture_bytes();
    }

    #[cfg(feature = "test-util")]
    pub fn clear_caches(&self) {
        self.caches.clear();
    }

    pub fn is_rendering(&self) -> bool {
        self.turn.is_taken_or_waited_for()
    }

    pub fn is_gpu_lost(&self) -> bool {
        self.gpu.is_lost()
    }

    pub fn gpu_loss_suspects(&self) -> Vec<GpuSuspect> {
        self.in_flight.suspects()
    }

    pub fn set_gpu_skips(&self, skips: impl IntoIterator<Item = (SourceId, InstanceId)>) {
        let mut by_source: HashMap<SourceId, HashSet<InstanceId>> = HashMap::new();
        for (source, at) in skips {
            by_source.entry(source).or_default().insert(at);
        }
        *self.gpu_skips.lock() = by_source
            .into_iter()
            .map(|(source, ids)| (source, Arc::new(ids)))
            .collect();
    }

    #[cfg(feature = "test-util")]
    pub fn debug_hang(&self, suspects: Vec<GpuSuspect>) {
        self.in_flight.hang(suspects);
    }

    #[cfg(feature = "test-util")]
    pub fn fail_next_run_with_a_gpu_error(&self) {
        self.inject_gpu_error.store(true, Ordering::Relaxed);
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn raise_injected_gpu_error(&self) {
        if self.inject_gpu_error.swap(false, Ordering::Relaxed) {
            const READ_AND_WRITE_MAPPING_IS_INVALID: wgpu::BufferUsages =
                wgpu::BufferUsages::MAP_READ.union(wgpu::BufferUsages::MAP_WRITE);
            drop(self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("injected gpu error"),
                size: 4,
                usage: READ_AND_WRITE_MAPPING_IS_INVALID,
                mapped_at_creation: false,
            }));
        }
    }

    #[cfg(feature = "test-util")]
    pub fn fill_every_texel_raw_outputs_with(&self, marker: f32) {
        *self.every_texel_output_marker.lock().unwrap() = Some(marker);
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn every_texel_output_marker(&self) -> Option<f32> {
        *self.every_texel_output_marker.lock().unwrap()
    }

    #[cfg(feature = "test-util")]
    pub fn set_loop_budget(&self, on: bool) {
        self.pipelines.set_loop_budget(on);
        self.units.lock().clear();
    }
}
