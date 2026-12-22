use super::*;
use crate::exec::{MAX_FUSED, ToolVersion};
use crate::internal::Internal;
use crate::tool::{InputKind, Tool, ToolKind};
use crate::wgsl::ShaderError;
use crate::wgsl::assemble::{
    pass_inside_the_resample_unit, pass_unit, pixel_unit, writes_what_a_resample_reads,
};

const EVERY_DEVELOP_RUNS: [Internal; 8] = [
    Internal::Resample,
    Internal::ResampleInChunks,
    Internal::ResampleCodesInChunks,
    Internal::LinearizeCodes,
    Internal::WbScale,
    Internal::StampInto,
    Internal::StampFromProxy,
    Internal::ProxyDownsample,
];

const FEWEST_TOOLS_FUSED: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelinesWarmed {
    pub compiled: usize,
    pub panicked: usize,
    pub stopped_early: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepWarming {
    Yes,
    StopNow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Compile {
    Compiled,
    NothingToCompile,
    Panicked,
}

impl PipelinesWarmed {
    fn count(&mut self, compile: Compile) {
        match compile {
            Compile::Compiled => self.compiled += 1,
            Compile::NothingToCompile => {}
            Compile::Panicked => self.panicked += 1,
        }
    }
}

type BuildUnit<'t> = Box<dyn Fn() -> std::result::Result<ShaderUnit, ShaderError> + 't>;

type KeyedUnit<'t> = (ShaderUnitKey, BuildUnit<'t>);

impl Engine {
    pub fn warm_the_pipelines_of(
        &self,
        tools: &[ToolId],
        tools_edited_together: &[Vec<ToolId>],
        keep_warming: &dyn Fn() -> KeepWarming,
    ) -> PipelinesWarmed {
        let mut warmed = PipelinesWarmed::default();
        let internal = EVERY_DEVELOP_RUNS.into_iter().map(|shader| {
            let build: BuildUnit<'_> = Box::new(move || Ok(shader.unit()));
            (ShaderUnitKey::Internal(shader), build)
        });
        let of_the_tools = (tools.iter())
            .filter_map(|id| self.registry.tool(id))
            .flat_map(|def| units_a_lone_run_of(def));
        let fused = (tools_edited_together.iter())
            .filter_map(|together| self.unit_fusing_the_pixel_run_of(together));
        for (key, build) in internal.chain(of_the_tools).chain(fused) {
            if self.gpu.is_lost() || keep_warming() == KeepWarming::StopNow {
                warmed.stopped_early = true;
                return warmed;
            }
            warmed.count(compile_unless_it_panics(|| {
                let Ok(unit) = self.unit(key, || build()) else {
                    return Compile::NothingToCompile;
                };
                unit.pipeline(&self.pipelines, &self.gpu);
                Compile::Compiled
            }));
        }
        if self.gpu.is_lost() {
            warmed.stopped_early = true;
            return warmed;
        }
        warmed.count(compile_unless_it_panics(|| {
            self.encoder(Encoding::OutputSpace, encode::DISPLAY_FORMAT);
            Compile::Compiled
        }));
        warmed
    }

    fn unit_fusing_the_pixel_run_of(&self, together: &[ToolId]) -> Option<KeyedUnit<'_>> {
        let defs: Vec<&Tool> = (together.iter())
            .map(|id| {
                let def: &Tool = self.registry.tool(id)?;
                Some(def)
            })
            .collect::<Option<_>>()?;
        let fuses = (FEWEST_TOOLS_FUSED..=MAX_FUSED).contains(&defs.len())
            && defs.iter().all(|def| joins_a_pixel_run_of_the_stack(def));
        fuses.then(|| {
            let key = ShaderUnitKey::Pixel {
                format: crate::wgsl::WORKING,
                mask_out: false,
                tools: defs.iter().map(|def| ToolVersion::of(def)).collect(),
            };
            let build: BuildUnit<'_> =
                Box::new(move || pixel_unit(&defs, crate::wgsl::WORKING, false));
            (key, build)
        })
    }
}

fn compile_unless_it_panics(compile: impl FnOnce() -> Compile) -> Compile {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(compile)).unwrap_or(Compile::Panicked)
}

fn has_a_pixel_shader_of_its_own(def: &Tool) -> bool {
    def.kind.pixel_wgsl().is_some() && !matches!(def.kind, ToolKind::RangeMask { .. })
}

fn joins_a_pixel_run_of_the_stack(def: &Tool) -> bool {
    has_a_pixel_shader_of_its_own(def) && def.input == InputKind::Rgb
}

fn units_a_lone_run_of(def: &Tool) -> Vec<KeyedUnit<'_>> {
    let mut units: Vec<KeyedUnit<'_>> = Vec::new();
    if has_a_pixel_shader_of_its_own(def) {
        let format = match def.input {
            InputKind::Mosaic => wgpu::TextureFormat::R32Float,
            InputKind::Rgb | InputKind::Mask => crate::wgsl::WORKING,
        };
        units.push((
            ShaderUnitKey::Pixel {
                format,
                mask_out: false,
                tools: vec![ToolVersion::of(def)],
            },
            Box::new(move || pixel_unit(&[def], format, false)),
        ));
    }
    if let Some(graph) = def.kind.graph() {
        for pass in &graph.passes {
            units.push((
                ShaderUnitKey::Pass {
                    tool: ToolVersion::of(def),
                    pass: pass.name.clone(),
                },
                Box::new(move || pass_unit(def, graph, pass)),
            ));
        }
        let last = graph.passes.last();
        if let (ToolKind::Demosaic(_), Some(pass)) = (
            &def.kind,
            last.filter(|pass| writes_what_a_resample_reads(pass)),
        ) {
            units.push((
                ShaderUnitKey::PassInsideTheResample {
                    tool: ToolVersion::of(def),
                    pass: pass.name.clone(),
                },
                Box::new(move || pass_inside_the_resample_unit(def, graph, pass)),
            ));
        }
    }
    units
}
