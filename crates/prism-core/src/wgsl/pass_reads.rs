use super::globals::{CORE_GROUP, CoreBinding, PARAMS_GROUP};
use naga::{Expression, Handle, Statement};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

const PARAMS_UNIFORM_BINDING: u32 = 0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PassReads {
    pub(crate) params_bytes: Vec<Range<usize>>,
    pub(crate) atlas: bool,
    pub(crate) luts: bool,
    pub(crate) data: bool,
    pub(crate) tool_textures: bool,
}

impl PassReads {
    pub(crate) fn everything() -> Self {
        Self {
            params_bytes: std::iter::once(0..usize::MAX).collect(),
            atlas: true,
            luts: true,
            data: true,
            tool_textures: true,
        }
    }

    pub(crate) fn only_images_and_site() -> Self {
        Self {
            params_bytes: Vec::new(),
            atlas: false,
            luts: false,
            data: false,
            tool_textures: false,
        }
    }

    pub(crate) fn of(module: &naga::Module, info: &naga::valid::ModuleInfo) -> Self {
        let [entry] = module.entry_points.as_slice() else {
            return Self::everything();
        };
        let globals_used = info.get_entry_point(0);
        let mut reads = Self::only_images_and_site();
        for (global, var) in module.global_variables.iter() {
            let Some(binding) = &var.binding else {
                continue;
            };
            if globals_used[global].is_empty() {
                continue;
            }
            let is = |core: CoreBinding| binding.binding == core.index();
            match binding.group {
                CORE_GROUP => {
                    reads.atlas |= is(CoreBinding::Atlas);
                    reads.luts |= is(CoreBinding::Luts);
                    reads.data |= is(CoreBinding::Data);
                }
                PARAMS_GROUP if binding.binding == PARAMS_UNIFORM_BINDING => {
                    let mut walk = UniformWalk {
                        module,
                        info,
                        uniform: global,
                        read: Vec::new(),
                        walked: HashSet::new(),
                    };
                    walk.function(&entry.function, globals_used, &[]);
                    reads.params_bytes = joined(walk.read);
                }
                PARAMS_GROUP => reads.tool_textures = true,
                _ => {}
            }
        }
        reads
    }

    pub(crate) fn params_read<'u>(&self, uniform: &'u [u8]) -> Vec<&'u [u8]> {
        let within = |at: usize| at.min(uniform.len());
        (self.params_bytes.iter())
            .map(|r| &uniform[within(r.start)..within(r.end)])
            .collect()
    }

    pub(crate) fn overlaps_params(&self, bytes: &Range<usize>) -> bool {
        (self.params_bytes.iter()).any(|r| r.start < bytes.end && bytes.start < r.end)
    }
}

fn joined(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct UniformPart {
    at: u32,
    ty: Handle<naga::Type>,
}

type PartsByArgument = Vec<(u32, UniformPart)>;

struct UniformWalk<'m> {
    module: &'m naga::Module,
    info: &'m naga::valid::ModuleInfo,
    uniform: Handle<naga::GlobalVariable>,
    read: Vec<Range<usize>>,
    walked: HashSet<(Handle<naga::Function>, PartsByArgument)>,
}

impl UniformWalk<'_> {
    fn function(
        &mut self,
        function: &naga::Function,
        info: &naga::valid::FunctionInfo,
        arguments: &[(u32, UniformPart)],
    ) {
        let mut parts: HashMap<Handle<Expression>, UniformPart> = HashMap::new();
        let mut uses_followed: HashMap<Handle<Expression>, usize> = HashMap::new();
        for (expression, kind) in function.expressions.iter() {
            let part = match *kind {
                Expression::GlobalVariable(global) if global == self.uniform => Some(UniformPart {
                    at: 0,
                    ty: self.module.global_variables[global].ty,
                }),
                Expression::FunctionArgument(index) => (arguments.iter())
                    .find(|(argument, _)| *argument == index)
                    .map(|(_, part)| *part),
                Expression::Load { pointer } => parts.get(&pointer).copied().inspect(|_| {
                    *uses_followed.entry(pointer).or_default() += 1;
                }),
                Expression::AccessIndex { base, index } => parts
                    .get(&base)
                    .and_then(|part| self.member(*part, index))
                    .inspect(|_| *uses_followed.entry(base).or_default() += 1),
                _ => None,
            };
            if let Some(part) = part {
                parts.insert(expression, part);
            }
        }
        self.calls_in(&function.body, &parts, &mut uses_followed);
        for (expression, part) in &parts {
            let followed = uses_followed.get(expression).copied().unwrap_or(0);
            if info[*expression].ref_count > followed {
                let size = self.module.types[part.ty].inner.size(self.module.to_ctx());
                self.read.push(part.at as usize..(part.at + size) as usize);
            }
        }
    }

    fn member(&self, whole: UniformPart, index: u32) -> Option<UniformPart> {
        let naga::TypeInner::Struct { members, .. } = &self.module.types[whole.ty].inner else {
            return None;
        };
        let member = members.get(index as usize)?;
        Some(UniformPart {
            at: whole.at + member.offset,
            ty: member.ty,
        })
    }

    fn calls_in(
        &mut self,
        block: &naga::Block,
        parts: &HashMap<Handle<Expression>, UniformPart>,
        uses_followed: &mut HashMap<Handle<Expression>, usize>,
    ) {
        for statement in block.iter() {
            match statement {
                Statement::Call {
                    function,
                    arguments,
                    ..
                } => {
                    let handed_over: PartsByArgument = (arguments.iter().enumerate())
                        .filter_map(|(i, argument)| Some((i as u32, *parts.get(argument)?)))
                        .collect();
                    for (i, _) in &handed_over {
                        *uses_followed.entry(arguments[*i as usize]).or_default() += 1;
                    }
                    if self.walked.insert((*function, handed_over.clone())) {
                        let (module, info) = (self.module, self.info);
                        self.function(&module.functions[*function], &info[*function], &handed_over);
                    }
                }
                Statement::Block(inner) => self.calls_in(inner, parts, uses_followed),
                Statement::If { accept, reject, .. } => {
                    self.calls_in(accept, parts, uses_followed);
                    self.calls_in(reject, parts, uses_followed);
                }
                Statement::Switch { cases, .. } => {
                    for case in cases {
                        self.calls_in(&case.body, parts, uses_followed);
                    }
                }
                Statement::Loop {
                    body, continuing, ..
                } => {
                    self.calls_in(body, parts, uses_followed);
                    self.calls_in(continuing, parts, uses_followed);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMOUNT: Range<usize> = 0..4;
    const PAD: Range<usize> = 8..16;
    const RADIUS: Range<usize> = 4..8;
    const CURVE_ROW: Range<usize> = 16..20;
    const CURVE: Range<usize> = 16..32;
    const PARAMS: Range<usize> = 0..32;

    fn pass_whose_run_returns(body: &str, helpers: &str) -> crate::wgsl::ValidatedModule {
        let src = format!(
            "struct Globals {{ scale: f32 }}\n\
             struct Curve {{ row: f32, slope: f32, tint: vec2f }}\n\
             struct Params {{ amount: f32, radius: f32, pad: vec2f, curve: Curve }}\n\
             struct PassCtx {{ px: vec2i }}\n\
             @group(0) @binding(0) var<uniform> core_globals: Globals;\n\
             @group(0) @binding(1) var core_input: texture_2d<f32>;\n\
             @group(0) @binding(2) var core_atlas: texture_2d<f32>;\n\
             @group(1) @binding(0) var<uniform> core_internal_params: Params;\n\
             @group(1) @binding(1) var bitmap: texture_2d<f32>;\n\
             @group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;\n\
             {helpers}\n\
             fn run(ctx: PassCtx, p: Params) -> vec4f {{ {body} }}\n\
             @compute @workgroup_size(8, 8)\n\
             fn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
                 let px = vec2i(id.xy);\n\
                 textureStore(core_out, px, run(PassCtx(px), core_internal_params));\n\
             }}\n"
        );
        crate::wgsl::ValidatedModule::of_source(&src).expect("the test pass is valid")
    }

    fn reads_of_a_pass_whose_run_returns(body: &str, helpers: &str) -> PassReads {
        let pass = pass_whose_run_returns(body, helpers);
        PassReads::of(&pass.module, &pass.info)
    }

    fn only_params(params_bytes: &[Range<usize>]) -> PassReads {
        PassReads {
            params_bytes: params_bytes.to_vec(),
            ..PassReads::only_images_and_site()
        }
    }

    #[test]
    fn a_pass_that_reads_only_its_input_and_globals_ignores_the_params() {
        let reads = reads_of_a_pass_whose_run_returns(
            "return textureLoad(core_input, ctx.px, 0) * core_globals.scale;",
            "",
        );
        assert_eq!(reads, only_params(&[]));
    }

    #[test]
    fn a_pass_reads_the_bytes_of_the_params_it_names() {
        let reads = reads_of_a_pass_whose_run_returns("return vec4f(p.radius);", "");
        assert_eq!(reads, only_params(&[RADIUS]));
        let reads =
            reads_of_a_pass_whose_run_returns("return vec4f(p.amount, p.curve.row, 0, 0);", "");
        assert_eq!(reads, only_params(&[AMOUNT, CURVE_ROW]));
    }

    #[test]
    fn params_handed_to_a_helper_count_only_where_the_helper_reads_them() {
        let reads = reads_of_a_pass_whose_run_returns(
            "if (ctx.px.x > 0) { return vec4f(strength(p)); } return vec4f(0.0);",
            "fn strength(q: Params) -> f32 { return deeper(q.curve) + q.amount; }\n\
             fn deeper(c: Curve) -> f32 { return c.row; }",
        );
        assert_eq!(reads, only_params(&[AMOUNT, CURVE_ROW]));
    }

    #[test]
    fn a_helper_that_reads_the_uniform_itself_counts() {
        let reads = reads_of_a_pass_whose_run_returns(
            "return vec4f(strength());",
            "fn strength() -> f32 { return core_internal_params.radius; }",
        );
        assert_eq!(reads, only_params(&[RADIUS]));
    }

    #[test]
    fn a_loop_budget_does_not_change_what_a_pass_reads() {
        let written = pass_whose_run_returns(
            "var sum = 0.0; for (var i = 0; i < ctx.px.x; i++) { sum += strength(p); } \
             return vec4f(sum);",
            "fn strength(q: Params) -> f32 { var s = q.curve.row; \
             while (s < q.amount) { s += 1.0; } return s; }",
        );
        let mut budgeted = (*written.module).clone();
        crate::wgsl::budget::apply(&mut budgeted, 8);
        let info = crate::wgsl::validate_module(&budgeted).expect("the budgeted pass is valid");
        let reads = PassReads::of(&budgeted, &info);
        assert_eq!(reads, PassReads::of(&written.module, &written.info));
        assert_eq!(reads, only_params(&[AMOUNT, CURVE_ROW]));
    }

    #[test]
    fn a_helper_no_pass_calls_reads_nothing() {
        let reads = reads_of_a_pass_whose_run_returns(
            "return vec4f(0.0);",
            "fn unused() -> f32 { return core_internal_params.radius; }",
        );
        assert_eq!(reads, only_params(&[]));
    }

    #[test]
    fn copying_params_into_a_variable_reads_all_that_was_copied() {
        let whole = reads_of_a_pass_whose_run_returns("var q = p; return vec4f(q.amount);", "");
        assert_eq!(whole, only_params(&[PARAMS]));
        let part = reads_of_a_pass_whose_run_returns("var c = p.curve; return vec4f(c.slope);", "");
        assert_eq!(part, only_params(&[CURVE]));
    }

    #[test]
    fn a_component_reads_the_whole_vector_it_is_in() {
        let reads = reads_of_a_pass_whose_run_returns("return vec4f(p.pad.y);", "");
        assert_eq!(reads, only_params(&[PAD]));
    }

    #[test]
    fn render_wide_data_and_tool_textures_are_told_apart_from_params() {
        let table = "fn table(px: vec2i) -> vec4f { return textureLoad(core_atlas, px, 0); }";
        let reads = reads_of_a_pass_whose_run_returns("return table(ctx.px);", table);
        assert_eq!(
            reads,
            PassReads {
                atlas: true,
                ..only_params(&[])
            }
        );
        let reads = reads_of_a_pass_whose_run_returns("return textureLoad(bitmap, ctx.px, 0);", "");
        assert_eq!(
            reads,
            PassReads {
                tool_textures: true,
                ..only_params(&[])
            }
        );
    }

    #[test]
    fn a_pass_that_may_read_everything_reads_a_whole_uniform_of_any_size() {
        let uniform = [7u8; 48];
        assert_eq!(
            PassReads::everything().params_read(&uniform),
            vec![&uniform[..]]
        );
    }
}
