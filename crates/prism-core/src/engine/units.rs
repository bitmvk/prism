use crate::gpu::{Compiled, GpuContext, PipelineCache};
use crate::lock::Leaf;
use crate::wgsl::assemble::{ShaderUnit, looks_under_its_dabs};
use crate::wgsl::pass_reads::PassReads;
use std::sync::{Arc, OnceLock};

pub(crate) struct EngineUnit {
    pub(crate) content_hash: u64,
    pub(crate) reads: PassReads,
    pub(crate) run_can_repeat: bool,
    pub(crate) looks_under_its_dabs: bool,
    source_until_compiled: Leaf<Option<Arc<ShaderUnit>>>,
    pipeline: OnceLock<Arc<Compiled>>,
}

impl EngineUnit {
    pub(crate) fn new(unit: ShaderUnit) -> Self {
        Self {
            content_hash: unit.id.content_hash(),
            reads: unit.reads.clone(),
            run_can_repeat: unit.run_can_repeat,
            looks_under_its_dabs: looks_under_its_dabs(&unit),
            source_until_compiled: Leaf::new(Some(Arc::new(unit))),
            pipeline: OnceLock::new(),
        }
    }

    pub(crate) fn pipeline(&self, cache: &PipelineCache, gpu: &GpuContext) -> Arc<Compiled> {
        if let Some(pipeline) = self.pipeline.get() {
            return pipeline.clone();
        }
        let source = self.source_until_compiled.lock().clone();
        let pipeline = self
            .pipeline
            .get_or_init(|| {
                let source = source.expect("the source is let go only once the pipeline is set");
                cache.get(gpu, &source)
            })
            .clone();
        self.source_until_compiled.lock().take();
        pipeline
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::Internal;

    #[test]
    fn a_compiled_unit_lets_its_source_and_module_go_and_keeps_the_pipeline() {
        let gpu = crate::testing::gpu();
        let cache = PipelineCache::default();
        let unit = EngineUnit::new(Internal::Resample.unit());
        let source =
            Arc::downgrade((unit.source_until_compiled.lock().as_ref()).expect("not compiled yet"));
        let first = unit.pipeline(&cache, &gpu);
        assert!(source.upgrade().is_none(), "nothing holds the source");
        assert!(Arc::ptr_eq(&first, &unit.pipeline(&cache, &gpu)));
    }
}
