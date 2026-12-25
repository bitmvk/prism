use super::*;

pub(crate) const MAX_TILE_SIDE_PX: u32 = 2048;

const MIB_BYTES: u64 = 1024 * 1024;

impl State {
    pub(crate) fn gpu_lost(&self) -> bool {
        self.engine.get().is_some_and(|e| e.is_gpu_lost())
    }

    pub(crate) fn engine_lost(&mut self) {
        let blamed = crate::gpu_loss::blame(self);
        crate::diag::log(format!(
            "engine_lost reason={}",
            blamed.as_deref().unwrap_or("unknown")
        ));
        pending_guides::settle(self);
        library_ui::save_now(self);
        self.end_session();
        self.exporting.abandon();
        self.engine.lose();
        crate::gpu_loss::notice(self, blamed);
        if let Some(gpu) = own_gpu() {
            self.start_engine(gpu);
        }
    }

    pub(crate) fn gpu_arrived(&mut self, gpu: GpuContext, supported: bool) {
        let adapter = gpu.device.adapter_info();
        let limits = gpu.device.limits();
        crate::diag::log(format!(
            "gpu_arrived supported={supported} name={} backend={:?} device_type={:?} max_texture_dimension_2d={} max_compute_invocations_per_workgroup={}",
            adapter.name,
            adapter.backend,
            adapter.device_type,
            limits.max_texture_dimension_2d,
            limits.max_compute_invocations_per_workgroup
        ));
        if let Some(old) = self.engine.get() {
            old.gpu().mark_lost();
            self.engine_lost();
        }
        self.startup.cancel();
        if !supported {
            self.engine_cannot_start("Vulkan required");
            return;
        }
        self.start_engine(gpu);
    }

    fn engine_cannot_start(&mut self, why: impl std::fmt::Display) {
        let why = why.to_string();
        crate::diag::log(format!("engine_cannot_start why={why}"));
        self.toast_what_happened(format!("GPU unavailable: {why}"), ToastKind::Error);
        self.engine.cannot_start();
        crate::tool_sources::install_those_awaiting_the_device(self);
        library_ui::batch::start_the_waiting_batch(self);
    }

    pub(crate) fn start_engine(&mut self, gpu: GpuContext) {
        self.engine.starting();
        let tools = self.sources.tool_set();
        self.startup.request(move || {
            guard(
                move || {
                    let limits = prism_core::DeviceLimits::of(&gpu);
                    make_engine_with(gpu, tools.registry(limits))
                },
                |e| e,
            )
        });
    }

    pub(crate) fn set_engine(&mut self, keyed: prism_core::engine::KeyedEngine) {
        let eng = &keyed.engine;
        crate::gpu_loss::engine_ready(self, eng);
        self.app_data.apply_lens_profiles(eng, &keyed.host_data);
        crate::tool_sources::learn_tools(self, eng);
        self.icons.learn_the_icons_of(eng.registry().tools());
        if let Some(before) = self.engine.get() {
            self.hook_failures
                .borrow_mut()
                .forget_tools_redefined(before.registry(), eng.registry());
        }
        self.engine.put(keyed);
        self.warm_the_pipelines_of_the_new_engine();
        crate::ai_masks::replace_the_installed_models(self);
        crate::tool_sources::install_those_awaiting_the_device(self);
        crate::gpu_loss::reopen(self);
        library_ui::develop_the_waiting_thumbnails(self);
        library_ui::batch::start_the_waiting_batch(self);
        if let Some(scene) = self.scene_pending.take() {
            scene(self);
        }
    }
}

#[cfg(not(test))]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    None
}

#[cfg(test)]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    Some(prism_core::testing::gpu())
}

#[cfg(test)]
pub(crate) fn make_engine(gpu: GpuContext) -> Result<prism_core::engine::KeyedEngine, String> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    make_engine_with(gpu, reg)
}

pub(crate) fn make_engine_with(
    gpu: GpuContext,
    reg: Registry,
) -> Result<prism_core::engine::KeyedEngine, String> {
    let keyed = prism_core::engine::KeyedEngine::new(gpu, reg);
    let eng = &keyed.engine;
    eng.set_max_tile(MAX_TILE_SIDE_PX.min(eng.max_tile()));
    let cache_budget = {
        #[cfg(target_os = "android")]
        {
            let ram = crate::device_memory::total_ram_bytes();
            let preferred_tile = crate::device_memory::android_preferred_tile_side_px(ram);
            eng.set_preferred_tile(preferred_tile.min(eng.max_tile()));
            let budget = crate::device_memory::android_engine_cache_budget(ram);
            eng.set_cache_budget(budget);
            eng.set_max_megapixels(64);
            budget
        }
        #[cfg(not(target_os = "android"))]
        {
            let budget = prism_core::engine::DESKTOP_CACHE_TOTAL;
            eng.set_cache_budget(budget);
            eng.set_max_megapixels(128);
            budget
        }
    };
    crate::diag::log(format!(
        "engine_config max_tile={} preferred_tile={} cache_mb={} max_mp={}",
        eng.max_tile(),
        eng.preferred_tile(),
        cache_budget / MIB_BYTES,
        eng.max_megapixels()
    ));
    Ok(keyed)
}

pub(crate) fn poll_the_engine(s: &mut State) -> Needs {
    let lost = s.gpu_lost();
    if lost {
        s.engine_lost();
    }
    let Some(r) = s.startup.take() else {
        return Needs::rebuild_if(lost);
    };
    match r {
        Ok(eng) => s.set_engine(eng),
        Err(e) => s.engine_cannot_start(e),
    }
    Needs::REBUILD
}
