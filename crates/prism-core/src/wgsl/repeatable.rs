use naga::{
    AddressSpace, Block, Expression, Function, GlobalVariable, ImageClass, Module, Statement,
    StorageAccess, TypeInner,
};

pub(crate) fn can_run_many_times_in_one_invocation(module: &Module, function: &str) -> bool {
    (module.functions.iter())
        .find(|(_, f)| f.name.as_deref() == Some(function))
        .is_some_and(|(_, f)| is_repeatable(module, f))
}

fn is_repeatable(module: &Module, function: &Function) -> bool {
    let only_uses_read_only_globals = (function.expressions.iter()).all(|(_, e)| match e {
        Expression::GlobalVariable(global) => {
            is_read_only(module, &module.global_variables[*global])
        }
        _ => true,
    });
    only_uses_read_only_globals && has_only_repeatable_statements(module, &function.body)
}

fn is_read_only(module: &Module, global: &GlobalVariable) -> bool {
    match global.space {
        AddressSpace::Uniform => true,
        AddressSpace::Storage { access } => access == StorageAccess::LOAD,
        AddressSpace::Handle => !matches!(
            module.types[global.ty].inner,
            TypeInner::Image {
                class: ImageClass::Storage { .. },
                ..
            }
        ),
        _ => false,
    }
}

fn has_only_repeatable_statements(module: &Module, block: &Block) -> bool {
    block.iter().all(|statement| match statement {
        Statement::Emit(_)
        | Statement::Store { .. }
        | Statement::Break
        | Statement::Continue
        | Statement::Return { .. } => true,
        Statement::Block(inner) => has_only_repeatable_statements(module, inner),
        Statement::If { accept, reject, .. } => {
            has_only_repeatable_statements(module, accept)
                && has_only_repeatable_statements(module, reject)
        }
        Statement::Switch { cases, .. } => {
            (cases.iter()).all(|case| has_only_repeatable_statements(module, &case.body))
        }
        Statement::Call { function, .. } => is_repeatable(module, &module.functions[*function]),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOBALS: &str = "
        struct Params { amount: f32 }
        @group(0) @binding(0) var<uniform> params: Params;
        @group(0) @binding(1) var picture: texture_2d<f32>;
        @group(0) @binding(2) var<storage, read> table: array<f32, 4>;
        @group(0) @binding(3) var<storage, read_write> tally: atomic<u32>;
        @group(0) @binding(4) var<storage, read_write> notes: array<f32, 4>;
        @group(0) @binding(5) var written: texture_storage_2d<rgba32float, write>;
        var<workgroup> shared_level: f32;
        var<private> seen: f32;
    ";

    fn run_can_repeat(body: &str, helpers: &str) -> bool {
        let source =
            format!("{GLOBALS}\n{helpers}\nfn run(px: vec2i) -> f32 {{ {body} return 1.0; }}");
        let module = crate::wgsl::validate(&source).unwrap_or_else(|e| panic!("{body}: {e:?}"));
        can_run_many_times_in_one_invocation(&module, "run")
    }

    #[test]
    fn a_function_that_only_reads_and_computes_can_repeat() {
        for body in [
            "",
            "return textureLoad(picture, px, 0).r * params.amount + table[1];",
            "var level = 1.0; if (px.x > 2) { level = 2.0; } return level;",
            "switch px.x { case 1: { return 2.0; } default: { break; } }",
            "return halved(3.0);",
        ] {
            let helpers = "fn halved(v: f32) -> f32 { return v / 2.0; }";
            assert!(run_can_repeat(body, helpers), "{body}");
        }
    }

    const WHAT_CANNOT_REPEAT: [(&str, &str); 13] = [
        ("a workgroup barrier", "workgroupBarrier();"),
        ("a storage barrier", "storageBarrier();"),
        ("an atomic", "atomicAdd(&tally, 1u);"),
        ("an atomic read", "let count = atomicLoad(&tally);"),
        ("a workgroup read", "let level = shared_level;"),
        ("a workgroup write", "shared_level = 1.0;"),
        (
            "a uniform load",
            "let level = workgroupUniformLoad(&shared_level);",
        ),
        ("a private read", "let level = seen;"),
        ("a private write", "seen += 1.0;"),
        ("a write to a buffer", "notes[0] = 1.0;"),
        (
            "a write to an image",
            "textureStore(written, px, vec4f(1.0));",
        ),
        ("a loop", "for (var i = 0; i < 4; i++) {}"),
        (
            "a write through a pointer",
            "let note = &notes[1]; *note = 2.0;",
        ),
    ];

    #[test]
    fn a_function_that_synchronises_loops_or_keeps_state_cannot_repeat() {
        for (what, statement) in WHAT_CANNOT_REPEAT {
            assert!(!run_can_repeat(statement, ""), "{what}");
            let nested =
                format!("if (px.x > 1) {{ switch px.y {{ default: {{ {statement} }} }} }}");
            assert!(!run_can_repeat(&nested, ""), "{what} inside branches");
        }
    }

    #[test]
    fn a_function_whose_helpers_cannot_repeat_cannot_repeat() {
        for (what, statement) in WHAT_CANNOT_REPEAT {
            let helpers = format!(
                "fn innermost(px: vec2i) {{ {statement} }}\n\
                 fn helper(px: vec2i) {{ innermost(px); }}"
            );
            assert!(!run_can_repeat("helper(px);", &helpers), "{what}");
            assert!(
                run_can_repeat("", &helpers),
                "{what} in a helper never called"
            );
        }
    }

    #[test]
    fn a_function_that_hands_a_writable_global_to_a_helper_cannot_repeat() {
        let helpers = "fn raise(level: ptr<private, f32>) { *level = 2.0; }";
        assert!(!run_can_repeat("raise(&seen);", helpers));
    }

    #[test]
    fn a_missing_function_cannot_repeat() {
        let module = crate::wgsl::validate(GLOBALS).unwrap();
        assert!(!can_run_many_times_in_one_invocation(&module, "run"));
    }
}
