//! The loop budget: a naga IR pass that caps how many loop iterations one shader invocation
//! (one pixel of one dispatch) may run, so no tool, built-in or downloaded, can keep the GPU
//! busy forever.
//!
//! The pass adds a private counter (`core_internal_budget`, one per invocation) and puts this
//! at the top of every loop body in the module:
//!
//! ```wgsl
//! core_internal_budget = core_internal_budget + 1u;
//! if (core_internal_budget > BUDGET) { break; }
//! ```
//!
//! Every loop and every function shares the one counter, so the budget caps the total
//! iterations of an invocation, nested loops included. Once it runs out, each loop exits at
//! its next iteration, and the shader finishes with whatever it has computed so far. WGSL has
//! no recursion, so loops are the only way to run unbounded work.
//!
//! The budget bounds the work; it doesn't guarantee that a dispatch stays under the driver's
//! watchdog. A device loss that still happens is handled by the engine (see
//! `Engine::gpu_loss_suspects`).

use naga::{
    AddressSpace, BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal,
    Module, Range, Scalar, Span, Statement, Type, TypeInner,
};

/// Loop iterations per invocation a tool gets unless its manifest asks for more
/// (`loop_budget`). The built-ins peak around 150 (Subject's feather at 50 source px: a
/// 151-tap blur), so this leaves them a wide margin; `budget_keeps_builtins` in
/// `prism-tools/tests` checks that no built-in reaches it.
pub const DEFAULT_LOOP_BUDGET: u32 = 4096;

/// The most a tool may declare in `loop_budget`.
pub const MAX_LOOP_BUDGET: u32 = 65536;

/// The counter the pass adds. The `core_internal_` prefix keeps it out of tools' reach.
const COUNTER: &str = "core_internal_budget";

/// Adds the loop budget `limit` to every function and entry point of `module` (see the
/// module docs). The result still validates whenever `module` did.
pub fn apply(module: &mut Module, limit: u32) {
    let u32_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        Span::UNDEFINED,
    );
    let zero = module
        .global_expressions
        .append(Expression::Literal(Literal::U32(0)), Span::UNDEFINED);
    let counter = module.global_variables.append(
        GlobalVariable {
            name: Some(COUNTER.into()),
            space: AddressSpace::Private,
            binding: None,
            ty: u32_ty,
            init: Some(zero),
            memory_decorations: Default::default(),
        },
        Span::UNDEFINED,
    );
    for (_, f) in module.functions.iter_mut() {
        budget_function(f, counter, limit);
    }
    for ep in &mut module.entry_points {
        budget_function(&mut ep.function, counter, limit);
    }
}

fn budget_function(f: &mut Function, counter: Handle<GlobalVariable>, limit: u32) {
    let mut body = std::mem::take(&mut f.body);
    budget_block(&mut body, f, counter, limit);
    f.body = body;
}

/// Prepends the counter check to the body of every loop in `block`, nested blocks included.
fn budget_block(block: &mut Block, f: &mut Function, counter: Handle<GlobalVariable>, limit: u32) {
    for stmt in block.iter_mut() {
        match stmt {
            Statement::Loop {
                body, continuing, ..
            } => {
                budget_block(body, f, counter, limit);
                budget_block(continuing, f, counter, limit);
                body.splice(0..0, check(f, counter, limit));
            }
            Statement::Block(b) => budget_block(b, f, counter, limit),
            Statement::If { accept, reject, .. } => {
                budget_block(accept, f, counter, limit);
                budget_block(reject, f, counter, limit);
            }
            Statement::Switch { cases, .. } => {
                for c in cases {
                    budget_block(&mut c.body, f, counter, limit);
                }
            }
            _ => {}
        }
    }
}

/// `counter += 1; if (counter > limit) { break; }`, with its expressions added to `f`.
fn check(f: &mut Function, counter: Handle<GlobalVariable>, limit: u32) -> Block {
    let ex = &mut f.expressions;
    let mut add = |e: Expression| ex.append(e, Span::UNDEFINED);
    // Pointers and literals need no `Emit`; loads and arithmetic do.
    let ptr = add(Expression::GlobalVariable(counter));
    let one = add(Expression::Literal(Literal::U32(1)));
    let max = add(Expression::Literal(Literal::U32(limit)));
    let old = add(Expression::Load { pointer: ptr });
    let new = add(Expression::Binary {
        op: BinaryOperator::Add,
        left: old,
        right: one,
    });
    let over = add(Expression::Binary {
        op: BinaryOperator::Greater,
        left: new,
        right: max,
    });
    let mut out = Block::new();
    out.push(
        Statement::Emit(Range::new_from_bounds(old, over)),
        Span::UNDEFINED,
    );
    out.push(
        Statement::Store {
            pointer: ptr,
            value: new,
        },
        Span::UNDEFINED,
    );
    out.push(
        Statement::If {
            condition: over,
            accept: Block::from_vec(vec![Statement::Break]),
            reject: Block::new(),
        },
        Span::UNDEFINED,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(m: &Module) {
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(m)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn budgeted_modules_still_validate() {
        let src = r#"
fn helper(n: i32) -> f32 {
    var s = 0.0;
    for (var i = 0; i < n; i++) {
        for (var j = 0; j < n; j++) { s += f32(j); }
        if (s > 3.0) { continue; }
        switch (i) { case 1: { break; } default: { loop { s += 1.0; if (s > 9.0) { break; } } } }
    }
    while (s < 100.0) { s *= 2.0; }
    loop { s += 1.0; continuing { break if s > 200.0; } }
    return s;
}
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    var x = helper(i32(id.x));
    for (var k = 0u; k < id.y; k++) { x += 1.0; }
}
"#;
        let mut m = naga::front::wgsl::parse_str(src).unwrap();
        validate(&m);
        apply(&mut m, 7);
        validate(&m);
        let counter = m
            .global_variables
            .iter()
            .find(|(_, g)| g.name.as_deref() == Some(COUNTER));
        assert!(counter.is_some());
    }
}
