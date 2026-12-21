use super::globals::{CORE_GROUP, CoreBinding, PARAMS_GROUP};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PassReads {
    OnlyItsImagesAndSite,
    ParamsOrSharedData,
}

const RUN: &str = "run";
const RUN_ARGUMENT_HOLDING_THE_PARAMS: u32 = 1;
const PARAMS_UNIFORM_BINDING: u32 = 0;

impl PassReads {
    pub(crate) fn of(module: &naga::Module) -> Self {
        let Ok(info) = super::validate_module(module) else {
            return Self::ParamsOrSharedData;
        };
        let [_] = module.entry_points.as_slice() else {
            return Self::ParamsOrSharedData;
        };
        let entry = info.get_entry_point(0);
        let reads_more_than_its_site = module.global_variables.iter().any(|(global, g)| {
            let Some(binding) = &g.binding else {
                return false;
            };
            !entry[global].is_empty()
                && match (binding.group, binding.binding) {
                    (CORE_GROUP, b) => !Self::set_per_dispatch(b),
                    (PARAMS_GROUP, PARAMS_UNIFORM_BINDING) => {
                        Self::params_reach_tool_code(module, &info, global)
                    }
                    (PARAMS_GROUP, _) => true,
                    _ => false,
                }
        });
        match reads_more_than_its_site {
            true => Self::ParamsOrSharedData,
            false => Self::OnlyItsImagesAndSite,
        }
    }

    fn set_per_dispatch(binding: u32) -> bool {
        binding == CoreBinding::Globals.index() || binding == CoreBinding::Input.index()
    }

    fn params_reach_tool_code(
        module: &naga::Module,
        info: &naga::valid::ModuleInfo,
        params: naga::Handle<naga::GlobalVariable>,
    ) -> bool {
        let read_by_a_function =
            (module.functions.iter()).any(|(f, _)| !info[f][params].is_empty());
        let Some((run, run_fn)) =
            (module.functions.iter()).find(|(_, f)| f.name.as_deref() == Some(RUN))
        else {
            return true;
        };
        let run_reads_its_params = (run_fn.expressions.iter()).any(|(e, expr)| {
            matches!(
                expr,
                naga::Expression::FunctionArgument(RUN_ARGUMENT_HOLDING_THE_PARAMS)
            ) && info[run][e].ref_count > 0
        });
        read_by_a_function || run_reads_its_params
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass_whose_run_returns(body: &str, helpers: &str) -> naga::Module {
        let src = format!(
            "struct Globals {{ scale: f32 }}\n\
             struct Params {{ amount: f32 }}\n\
             struct PassCtx {{ px: vec2i }}\n\
             @group(0) @binding(0) var<uniform> core_globals: Globals;\n\
             @group(0) @binding(1) var core_input: texture_2d<f32>;\n\
             @group(0) @binding(2) var core_atlas: texture_2d<f32>;\n\
             @group(1) @binding(0) var<uniform> core_internal_params: Params;\n\
             @group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;\n\
             {helpers}\n\
             fn run(ctx: PassCtx, p: Params) -> vec4f {{ {body} }}\n\
             @compute @workgroup_size(8, 8)\n\
             fn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
                 let px = vec2i(id.xy);\n\
                 textureStore(core_out, px, run(PassCtx(px), core_internal_params));\n\
             }}\n"
        );
        naga::front::wgsl::parse_str(&src).expect("the test pass parses")
    }

    #[test]
    fn a_pass_that_reads_only_its_input_and_globals_ignores_the_params() {
        let module = pass_whose_run_returns(
            "return textureLoad(core_input, ctx.px, 0) * core_globals.scale;",
            "",
        );
        assert_eq!(PassReads::of(&module), PassReads::OnlyItsImagesAndSite);
    }

    #[test]
    fn a_pass_that_reads_a_param_depends_on_the_params() {
        let module =
            pass_whose_run_returns("return textureLoad(core_input, ctx.px, 0) * p.amount;", "");
        assert_eq!(PassReads::of(&module), PassReads::ParamsOrSharedData);
    }

    #[test]
    fn a_pass_that_hands_its_params_to_a_helper_depends_on_the_params() {
        let module = pass_whose_run_returns(
            "return vec4f(strength(p));",
            "fn strength(q: Params) -> f32 { return q.amount; }",
        );
        assert_eq!(PassReads::of(&module), PassReads::ParamsOrSharedData);
    }

    #[test]
    fn a_pass_that_reads_render_wide_data_depends_on_more_than_its_images() {
        let module = pass_whose_run_returns(
            "return table(ctx.px);",
            "fn table(px: vec2i) -> vec4f { return textureLoad(core_atlas, px, 0); }",
        );
        assert_eq!(PassReads::of(&module), PassReads::ParamsOrSharedData);
    }
}
