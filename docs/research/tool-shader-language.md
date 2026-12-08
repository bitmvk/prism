# Shader language for Prism tools

**Status (2026-12-08):** the recommended plan is in, with the owner's decisions; see
[tool-api-cleanup.md, section 9](../plans/tool-api-cleanup.md) and the contract for authors,
[tool-shaders.md](../formats/tool-shaders.md). Line references below are from before it.

**Question.** Should Prism's tools keep WGSL for pixel math, or switch to something
better, especially for users who write their own tools that are downloaded from third-party
sources ([tool-sources-luau.md](../plans/tool-sources-luau.md))?

**Scope.** This note covers only the language and the shipped shader format. The manifest,
the param kinds, the prelude's contents and the hooks belong to `docs/plans/tool-api-cleanup.md`.
Where the two meet (the shape of the pixel and pass contracts), this note says so and stops.

## Summary

**Keep WGSL as both the authoring language and the shipped format. Invest in the layer
around it, and do the sandboxing on naga's IR, where it works whatever language the
author started from.**

- WGSL is the only option that is all three of: a primary input to the naga 30.0.1 that
  Prism already links, pure Rust on the device, and a text format a user can read before
  installing a package. Every other candidate either needs a native compiler that has no
  official Android build (Slang), has no on-device compiler (rust-gpu), is a secondary
  naga frontend (GLSL), or means writing and maintaining a compiler ourselves (DSL, Luau
  subset).
- The language is not what makes custom tools hard today. These are:
  1. The **pass boilerplate**: 30 of the 58 `.wgsl` files repeat
     `@compute`, the bounds check and `textureStore`.
  2. **Implicit names**: `params`, `core_out` and `tex_<name>` appear in pass sources
     without being declared there.
  3. **Error locations**: they point into the assembled shader, not the author's file.
  4. **No sandbox against hangs.**

  All four are fixable without changing the language.
- The language choice does not stop hangs. wgpu's default checks stop undefined behaviour,
  not long loops. A naga-IR pass that caps the work in each loop, plus an engine guard
  against crash loops, covers WGSL and any other source equally.
- Because the shipped format is WGSL text, authors who prefer Slang or WESL can still
  compile to WGSL on their own machine, as long as the output meets Prism's contract. That
  leaves them free to choose without Prism owning a second compiler.

**Runner-up: WESL** ("WGSL Extended", a strict superset of WGSL with modules, imports and
`@if` conditional compilation, available as the pure-Rust `wesl` crate). It would replace
Prism's text `#include` ([package.rs:195](../../crates/prism-core/src/package.rs:195)) and
the regex identifier mangler
([wgsl/mod.rs:558](../../crates/prism-core/src/wgsl/mod.rs:558)) with real module scoping,
and the 24 built-in tools would need no changes. It isn't the first pick because the crate
is still pre-1.0, its API changed between 0.1, 0.3 and 0.4, and its spec edition is
`2026_pre`. It is better adopted once Prism's own contract is frozen, not before.

## How the engine uses WGSL today (the constraints)

- **Prelude prepended to every shader.**
  [prelude.wgsl](../../crates/prism-core/src/wgsl/prelude.wgsl) declares group 0
  (`core_globals`, atlas, LUTs, `core_data`, probe;
  [prelude.wgsl:30](../../crates/prism-core/src/wgsl/prelude.wgsl:30)), `PixelCtx`
  ([:37](../../crates/prism-core/src/wgsl/prelude.wgsl:37)) and about 50 `core_*`
  helpers.
- **Generated param bindings.** `tool_decls`
  ([wgsl/mod.rs:191](../../crates/prism-core/src/wgsl/mod.rs:191)) emits a `Params`
  struct in uniform layout from the manifest's param kinds (`kind_ty`,
  [:97](../../crates/prism-core/src/wgsl/mod.rs:97)), plus blob texture bindings.
  `serialize_params` ([:479](../../crates/prism-core/src/wgsl/mod.rs:479)) writes the
  matching bytes. Every candidate language would need generated declarations in its own
  syntax.
- **Pixel fusion by text.** `pixel_unit`
  ([assemble.rs:76](../../crates/prism-core/src/wgsl/assemble.rs:76)) concatenates each
  tool's `apply(px, ctx, p)`. It prefixes each tool's declared names with `t{i}_` via
  `mangle`: naga parses the block to find the declared names, then a regex rewrites the
  identifiers ([wgsl/mod.rs:558](../../crates/prism-core/src/wgsl/mod.rs:558)). It then
  calls them in order inside one `core_main`. The executor groups up to 8 consecutive
  pixel tools ([exec.rs:2791](../../crates/prism-core/src/exec.rs:2791)). **Fusion
  depends on every tool's source being composable into one module.** This is the key
  constraint: any format that can't be merged at source or IR level loses fusion.
- **Geometry** chains compose `inverse()` functions the same way
  ([assemble.rs:149](../../crates/prism-core/src/wgsl/assemble.rs:149)).
- **Filters** are separate compute shaders per pass, with generated group-2 bindings
  named `tex_<intermediate>`, `core_mask` and `core_out`
  ([assemble.rs:204](../../crates/prism-core/src/wgsl/assemble.rs:204)). Halo is a
  manifest expression, not shader code (`halo = { param = "radius", factor = 3.0, add = 2 }`
  in `sharpen/tool.toml`), so it doesn't depend on the language.
- **`#include`** is textual, resolved from the package root with dedup and cycle checks
  ([package.rs:195](../../crates/prism-core/src/package.rs:195)).
- **Validation.** `naga::front::wgsl` plus `Validator` with all flags
  ([wgsl/mod.rs:545](../../crates/prism-core/src/wgsl/mod.rs:545)). This runs only when a
  unit is assembled ([assemble.rs:45](../../crates/prism-core/src/wgsl/assemble.rs:45)),
  so errors appear when a stack uses the tool, and their line numbers refer to the
  assembled source (prelude, then generated decls, then mangled tool code).
- **Compilation.** `create_shader_module` with `ShaderSource::Wgsl`
  ([gpu.rs:531](../../crates/prism-core/src/gpu.rs:531)) gets wgpu's default *checked*
  runtime checks (below). Device loss is recorded
  ([gpu.rs:65](../../crates/prism-core/src/gpu.rs:65)), but nothing links it to the tool
  that caused it.
- wgpu and naga are pinned to `=30.0.1` because of the Rune fork
  ([Cargo.toml:11](../../Cargo.toml:11)), so any extra frontend must work with that naga.

### What authors actually write

- **Pixel tools (17 of 24).** Pixel tools are short and need no boilerplate, for example
  `grain/shader.wgsl` (16 lines) and `vignette/shader.wgsl` (10 lines):
  ```wgsl
  fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
      if (p.amount == 0.0) { return px; }
      ...
      return vec4f(px.rgb * exp2(p.amount / 100.0 * 2.0 * w), px.a);
  }
  ```
  The contract is already about as simple as Shadertoy's `mainImage`.
- **Filter passes (3 filters, 1 mask modifier, 2 demosaic, 30 `@compute` files).** Every
  pass repeats `@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) …)`,
  `textureDimensions(core_out)`, the bounds check and `textureStore`. The pass also has to
  know the generated names `params`, `core_out` and `tex_h` (`sharpen/blur_v.wgsl`).
- **Loops.** Loops are bounded by hand: `min(i32(ceil(sigma * 3.0)), 24)` in
  `sharpen/blur_h.wgsl:6`. The brush loops to `p.strokes.count`, which is data-dependent
  (`mask/brush/shader.wgsl:3`). Nothing enforces either kind of bound.

## Sandboxing is mostly independent of the language

This applies to every candidate, so it comes first.

- **Memory safety.** By default, wgpu's `create_shader_module` applies
  `ShaderRuntimeChecks::checked()`, which includes `bounds_checks` and
  `force_loop_bounding`
  ([docs](https://docs.rs/wgpu/30.0.0/wgpu/struct.ShaderRuntimeChecks.html)). Prism
  already gets these ([gpu.rs:531](../../crates/prism-core/src/gpu.rs:531)).
- **`force_loop_bounding` doesn't prevent hangs.** It adds counters so that backend
  compilers can't treat an infinite loop as unreachable and optimise around it (the undefined-behaviour
  hazard). The docs warn against turning it off for untrusted code. Its counter is
  effectively unbounded, so it does nothing to stop a loop that runs for seconds
  ([wgpu PR #7080](https://github.com/gfx-rs/wgpu/pull/7080)).
- **What a hang does on Android.** A long dispatch trips the driver watchdog and comes back
  as `VK_ERROR_DEVICE_LOST`. Vendors don't document the timeouts. Arm recommends
  `VK_EXT_device_fault` for diagnosing it
  ([Arm blog](https://developer.arm.com/community/arm-community-blogs/b/mobile-graphics-and-gaming-blog/posts/diagnosing-vk-error-device-lost-on-mali-gpus-with-vk-ext-device-fault)).
  On some devices, the whole app or the compositor stalls first.
- **What stops hangs:**
  1. **A per-invocation work budget, injected on naga IR.** After validation, walk the
     `naga::Module`. Add a private counter that increments once per iteration of every
     `Loop`, and break out of the loop when it passes a cap (for example
     2¹⁶ iterations per invocation, or a manifest-declared value with an app maximum).
     Nested loops share the counter, so the cap is total work, not work per loop. Hand
     the result to wgpu as IR (`ShaderSource::Naga`, behind wgpu's `naga-ir` feature;
     check that the Rune fork exposes it) or write it back with `wgsl-out`. This works for
     every source language that becomes naga IR.
  2. **Static rejections at install:**
     - no `@group`/`@binding` declarations in tool code (bindings are generated only);
     - no `workgroup` variables or atomics outside the `Reduction` pass format;
     - no `enable` directives;
     - maximum source size, function count and nesting depth.
  3. **Bounded dispatches** (engine): tile sizes keep each submit short, so the budget
     times the tile area stays under the watchdog.
  4. **A crash-loop guard** (engine): write "dispatching tool X" to disk before submitting
     third-party work. If the next launch finds the marker after a device loss, turn tool
     X off and say so. Mirror the Luau rule "after 5 errors, that tool's hooks are off"
     (tool-sources-luau.md, Errors).
- **Where a language does help:** a restricted DSL without general loops (candidate 5)
  can prove bounds statically. No general-purpose shader language can, so for 1–7 the
  injected budget is what does the job.

## Comparison

| | Hobbyist authoring | Expert / multi-pass | On-device (Android, Rust) | Engine features (fusion, prelude, params, include, halo) | Sandbox | Tooling | Maturity / migration | Mobile perf |
|---|---|---|---|---|---|---|---|---|
| **1. WGSL + better authoring layer** | Good after the pass sugar; WGSL syntax is moderate (explicit `f32()` casts, `vec4f`) | Full control | Already shipping; naga `wgsl-in` is primary | All work as today | IR budget + static rejections | wgsl-analyzer LSP; naga errors with spans (need a source map) | Spec is a W3C CR; 0 migration | Baseline |
| **WESL (runner-up)** | Same as WGSL, plus real modules | Better code sharing | Pure-Rust `wesl` crate, runs at runtime | Modules replace `#include` and regex mangling; fusion still textual | Same as WGSL (output is WGSL) | wgsl-analyzer has WESL support work | Pre-1.0, `2026_pre`; 0 migration | Same |
| **2. Slang** | Familiar HLSL-like; heavier concepts | Generics, interfaces, modules | C++ compiler library, no official Android build; WGSL target WIP | Package-time only; output WGSL then works | Same as WGSL after translation | Good (VS Code extension, rich errors) | Mature for SPIR-V/HLSL, WGSL WIP; rewrite 58 files | Same after translation |
| **3. GLSL via naga** | Shadertoy familiarity | OK | `glsl-in` is pure Rust | Fusion needs IR-level linking (none in naga); no `#include` | Same IR budget | Shader-agnostic LSPs | Naga marks glsl-in as secondary; Vulkan GLSL 440+ only | Same |
| **4. rust-gpu** | Rust is hard for hobbyists | Great for Rust devs | No compiler on device; needs a pinned nightly | Only by shipping SPIR-V; fusion lost | IR budget via spv-in | rust-analyzer | Alpha; ruled out for downloads | Same/worse (SPIR-V → naga → GLSL on GLES) |
| **5. Prism DSL / node graph** | Best for simple grades if well designed | Poor unless it grows into Halide | Ours to build; tiny | Could add stencil-aware fusion and auto halo | Static bounds possible | We'd have to build it | Large build and permanent maintenance | Could beat hand fusion; usually won't |
| **6. Luau subset → WGSL** | One language for hooks and pixels, in theory | Poor (no vector types, no texture model) | Our own transpiler | We'd have to rebuild all of it | IR budget | luau-lsp won't know the subset rules | No existing transpiler; large ongoing cost | Depends on our codegen |
| **7. Ship naga IR / SPIR-V** | N/A (any source) | N/A | spv-in is primary; naga IR has no stable serialized form | Fusion needs IR linking; prelude must be linked | Same IR budget; more fuzz surface | Depends on source | Breaks readability of downloaded packages | Same |

## Candidates

### 1. Keep WGSL, improve the authoring layer (recommended)

- **Authoring.**
  - The pixel contract is already minimal.
  - Hobbyists will mostly struggle with explicit numeric casts (`f32(i)`), `let`/`var`,
    and the lack of implicit float/int conversions. These are real but small hurdles, and
    good error messages help.
  - Experts get the whole of WGSL.
- **Concrete improvements.** The exact contract is a public API decision; coordinate with
  tool-api-cleanup.md.
  - *Pass sugar.* Let a pass be `fn pass(px: vec2i, ctx: PixelCtx, p: Params) -> vec4f`,
    with the engine generating the `@compute` entry, the bounds check and the store. That
    removes the boilerplate from most of the 30 `@compute` files. Keep the raw
    `@compute main` form for reductions and other special passes.
  - *Explicit inputs.* Declare reads as parameters or named accessors. For example, the
    generator could emit `fn input_h(px: vec2i) -> vec4f` in place of a bare `tex_h` the
    author has to know about. The manifest's `reads = ["h"]` already says what exists.
  - *Source maps.* Have `expand_wgsl` and assembly record (file, line) for each emitted
    line. Rewrite naga's span-based errors (`emit_to_string`,
    [wgsl/mod.rs:541](../../crates/prism-core/src/wgsl/mod.rs:541)) to point at
    `grain/shader.wgsl:7`, not line 412 of a fused unit.
  - *Validate at install.* Assemble each tool standalone (a fused unit of one, each pass
    alone) when the package loads, so a broken package is refused up front instead of
    failing mid-render.
  - *Editor stubs.* Ship a generated `prism.wgsl` (the prelude plus a per-tool `Params`)
    or a `prism tool check` CLI on desktop, so wgsl-analyzer resolves `core_*`
    ([wgsl-analyzer](https://github.com/wgsl-analyzer/wgsl-analyzer)).
  - *Mangling.* The regex mangler works but is fragile, for example with a name that
    matches a struct member, or `@` attributes. Moving it to naga IR (rename in the
    `Module`), or to WESL modules later, removes that class of bug.
- **On-device.** Unchanged. naga `wgsl-in` is the primary frontend
  ([naga README](https://docs.rs/crate/naga)).
- **Engine features.** All are kept: fusion, prelude, generated params, halo, multi-pass.
- **Sandbox.** As in the section above.
- **Tooling.**
  - wgsl-analyzer (LSP, VS Code extension; type checking, go-to-definition).
  - naga errors carry spans; only the mapping back to source files is missing.
- **Maturity.**
  - WGSL is a W3C Candidate Recommendation and ships in browsers.
  - naga is wgpu's own frontend.
  - Migration: none for the 24 tools, and a mechanical edit if the pass sugar is adopted.
- **Performance.** Baseline. Fusion is the biggest performance lever, and it stays.

### WESL (runner-up, and a variant of 1)

- **What it adds.** WESL is a strict superset of WGSL. It adds `import` with module paths,
  `@if`/`@elif`/`@else` conditional compilation, and packages
  ([WESL extensions](https://wesl-lang.dev/docs/WESL-Extensions.html)).
- **The `wesl` crate.** It is pure Rust, works as a build-time or runtime library, and
  offers several manglers
  ([docs.rs wesl 0.4](https://docs.rs/wesl/0.4.3/wesl/)).
- **What it would fix in Prism.**
  - `#include` becomes `import package::shared::tone`, with symbol-level imports and no
    textual dedup.
  - Per-tool scoping comes from modules, not from the regex `t{i}_` prefix.
  - `@if` could replace duplicated variants.
- **Risks.**
  - It is pre-1.0. Its API names changed across 0.1, 0.3 and 0.4 (`Wesl::set_mangler`
    became `Compiler`).
  - The edition is `2026_pre`.
  - It brings its own WGSL parser alongside naga, which is more code on the device.
- **Migration.** None. Valid WGSL is valid WESL.
- **Verdict.** Adopt as a step after the contract is frozen, if module needs grow. It
  doesn't change the shipped format (it compiles to WGSL), so it can come later without
  breaking downloaded packages, as long as plain WGSL stays accepted.

### 2. Slang

- **Language.** Slang is HLSL-like, with modules, generics, interfaces and autodiff. It
  has a `-target wgsl` backend, but Slang's README still describes WGSL support as work in
  progress. The WGSL target lacks wave intrinsics, among other things
  ([WGSL target notes](https://shader-slanggithubio-aidanfnv-wip.readthedocs.io/en/latest/external/slang/docs/user-guide/a2-03-wgsl-target-specific.html)).
- **On-device.** The compiler is a large C++ library. The Rust binding
  ([`shader-slang`](https://lib.rs/crates/shader-slang), 0.1.0, July 2025) needs a local
  Slang install. Official builds cover desktop and an Emscripten `slang-wasm`
  ([build docs](https://shader-slanggithubio-aidanfnv-wip.readthedocs.io/en/latest/external/slang/docs/building.html)).
  Android exists only as a community build
  ([zeozeozeo/slang-android](https://github.com/zeozeozeo/slang-android)). In practice it
  is a package-time tool only.
- **Engine features.**
  - Package-time only: the output is WGSL, so everything works if the output meets
    Prism's contract.
  - Slang's module system doesn't know about Prism's generated `Params` or prelude. Authors
    would need a Slang-side stub of the prelude and generated param declarations, which is
    a second binding generator to maintain.
- **Authoring.** Nicer for experts coming from HLSL/Unity. Its type-system features don't
  help a grain or colour-grade tool.
- **Verdict.** Don't adopt as Prism's language. It stays available to authors who
  translate to WGSL themselves, which shipping WGSL allows.

### 3. GLSL via naga's frontend

- **Frontend status.** naga's `glsl-in` is pure Rust, but naga labels it secondary
  support (WGSL in is "fully validated"). It accepts Vulkan-flavoured GLSL 440 (partial),
  450 and 460 ([naga front/glsl](https://docs.rs/crate/naga/29.0.2/source/src/front/glsl/mod.rs)).
  Shadertoy-style GLSL ES 3.0 is not accepted as is.
- **Fusion.** Fusion assembles *source text*. Mixing a GLSL tool with WGSL tools in one
  fused unit would need IR-level module linking, which naga doesn't provide. naga_oil
  composes modules, but it is WGSL/GLSL-text based and Bevy-oriented
  ([naga_oil](https://github.com/bevyengine/naga_oil)). The alternative is translating
  GLSL to WGSL with naga (`glsl-in` → `wgsl-out`) at install, then fusing the WGSL text.
  That works, but error messages then come from a second-class frontend, and the
  generated `Params` would need a GLSL rendering too.
- **Verdict.** The familiarity gain is real but small, because Shadertoy GLSL isn't
  accepted anyway. It doubles the surface area and isn't worth it. Authors can run naga's
  CLI themselves.

### 4. rust-gpu and other Rust-as-shader approaches

- **Toolchain.** rust-gpu needs a specific pinned nightly (`nightly-2026-04-11` for
  `spirv-builder 0.10.0-alpha.1`) and a `rustc` codegen backend
  ([spirv-builder](https://docs.rs/spirv-builder/0.10.0-alpha.1/spirv_builder/)). There is
  no way to run it on a phone.
- **Shipping SPIR-V.** The only way to ship it in downloads is as SPIR-V (candidate 7),
  which loses source-level fusion and readability.
- **Built-ins.** Using it for built-ins only would split the engine into two kinds of
  tool. It would also add a nightly toolchain to the release build, which already runs
  serialized on one laptop.
- **Verdict.** **Ruled out** for downloaded tools, and not worth it for built-ins.

### 5. A Prism DSL or expression language (Halide-like, Shadertoy-like or a node graph)

- **Upside.**
  - Statically bounded loops.
  - Stencils declared, so halo is computed rather than declared by hand.
  - Filter fusion (Halide's whole point).
  - A node graph would suit a phone UI for simple grades.
- **Halide.** Halide itself has a WGSL backend, but it is a C++ JIT/AOT compiler, and its
  README says wgpu is unsupported because WGSL overrides are missing
  ([Halide WebGPU](https://halide-lang.org/docs/md_doc_2_web_g_p_u.html)). It is not
  usable on the device.
- **Downside of our own DSL.** It means designing and maintaining a language and its
  compiler, error messages, docs and editor support, forever. Expressions like
  `px * (1 + noise(pos, size) * amount)` cover grain and simple grades. They fall short as
  soon as an author wants an `if`, a loop or a helper function, and at that point the DSL
  grows into WGSL with worse tooling.
- **Verdict.** Not as the shader language. A later, *additional* "recipe" layer (a node
  graph that compiles to WGSL from built-in operations) could work well for hobbyists
  because it compiles into the recommended format. It is a product decision, not a
  language replacement (open question 3).

### 6. Luau, or a Luau subset, transpiled to WGSL

- **Existing work.** I found no maintained Luau→WGSL (or Lua→shader) transpiler.
- **Mismatch with the GPU.** Luau is dynamically typed and table-based, with GC and
  closures. A GPU subset would need static types (vectors, `f32`/`i32`/`u32`), no tables,
  no closures, no recursion and a texture model.
- **Effect on authors.** The result is a new language with Luau's syntax. "Valid Luau
  but not allowed in pixels" errors would be constant, and luau-lsp would accept code the
  subset rejects.
- **The one-language argument is weak here.** Hooks and pixels do different jobs. The
  Luau plan already keeps "pixel math in WGSL" ([tool-sources-luau.md, Runtime](../plans/tool-sources-luau.md)).
- **Verdict.** Reject.

### 7. naga IR or SPIR-V as the shipped format (source languages free)

- **naga IR** has no stable serialized form across versions. Prism pins naga to the Rune
  fork's version, so packages would break on every bump.
- **SPIR-V** is stable, and naga's `spv-in` is a primary frontend
  ([naga 30.0.1](https://docs.rs/crate/naga)). But:
  - Fusion and the prelude would need IR-level linking of modules, which naga doesn't do.
    That is a sizeable compiler project.
  - The generated `Params` declaration would need to be matched by the author's compiler,
    not generated in.
  - Downloaded packages would stop being readable, which matters for trust in third-party
    tools.
  - Untrusted binary SPIR-V is a larger parsing and fuzzing surface than WGSL text.
- **Verdict.** Reject as the shipped format. Do use naga IR *internally* as the stage where
  sandboxing (the loop budget) and renaming happen. Shipping WGSL text already gives
  "source languages free": WGSL is the interchange format, and anything that emits
  conforming WGSL works.

## Migration sketch (recommended option)

Each step changes engine code and needs no change to the 24 tools unless noted.

**Before outside tool sources ship:**

1. **Freeze and version the WGSL contract.** Fix the pixel signature, the pass signature,
   the prelude names, and the generated names for params and inputs. Tie them to the
   `package` integer in the index (tool-sources-luau.md, "package: the tool.toml/WGSL
   format version"). Decide here whether the pass sugar is in API 1 (open question 1),
   because adding it later is easy but removing the raw form is not.
2. **Validate at install.** Assemble each tool alone (pixel/geometry unit of one, each pass
   alone) when the package loads. Refuse the package with the first error.
3. **Source-mapped errors.** Make `expand_wgsl` and the assemblers keep a line map, and
   report `file:line:col` in the author's files.
4. **IR sandbox.**
   - Reject tool-declared bindings, `workgroup` variables, atomics outside reductions,
     `enable` directives and oversized modules.
   - Inject the per-invocation loop budget into the validated `naga::Module`.
   - Compile from IR, or write the result back to WGSL with `wgsl-out` if the Rune fork
     lacks `ShaderSource::Naga`.
   - Measure the ALU cost on the phone with the built-ins. A budget per *third-party*
     unit only is an option if the cost shows up.
5. **Crash-loop guard.** Persist which third-party unit is in flight. After a device loss
   or a crash during it, disable that tool on the next launch and show why.

**After (no compatibility risk):**

6. **Pass sugar.** Add the generated entry, bounds check and store. Port the 30
   `@compute` files mechanically, and keep the raw form for reductions.
7. **Mangling on IR.** Rename on IR instead of with the regex.
8. **Editor support.** A generated prelude stub and a desktop `prism tool check` that runs
   steps 2–4 and prints mapped errors.
9. **Optional: WESL imports** replacing `#include`, accepted alongside plain WGSL.

## Open questions for the owner

1. **Pass contract in API 1?** Should third-party filter passes get the generated-entry
   form (`fn pass(px, ctx, p) -> vec4f`) from day one, or ship the raw `@compute main`
   form and add sugar later? This is a public API decision; it overlaps with
   tool-api-cleanup.md.
2. **Loop budget value and visibility.** Should there be a fixed app-wide cap, or a
   manifest-declared `max_iterations` up to an app maximum? Should the cap also apply to
   built-ins, which costs a little ALU but gives one code path?
3. **Recipe/node layer.** Do you want a no-code "recipe" layer for hobbyists that
   compiles to WGSL? That is a product question, separate from the language.
4. **WESL timing.** Should WESL imports land before tool sources ship (packages written
   now use `import`), or after, with `#include` kept for API 1?
5. **What a device loss does.** Is "disable the tool, keep the stack, show a notice" the
   policy you want, or should the stack instance be skipped like a missing tool (as with
   a failing `migrate`)?
6. **Readable packages as a rule.** Should shipping readable shader source (WGSL) be a
   stated rule of the package format? That would rule out binary shader formats for good,
   as recommended here.

## Sources

- wgpu `ShaderRuntimeChecks`: https://docs.rs/wgpu/30.0.0/wgpu/struct.ShaderRuntimeChecks.html
- wgpu loop bounding PR: https://github.com/gfx-rs/wgpu/pull/7080
- naga frontends status: https://docs.rs/crate/naga
- naga GLSL frontend: https://docs.rs/crate/naga/29.0.2/source/src/front/glsl/mod.rs
- naga_oil: https://github.com/bevyengine/naga_oil
- WESL extensions: https://wesl-lang.dev/docs/WESL-Extensions.html ; crate https://docs.rs/wesl/0.4.3/wesl/
- Slang WGSL target: https://shader-slanggithubio-aidanfnv-wip.readthedocs.io/en/latest/external/slang/docs/user-guide/a2-03-wgsl-target-specific.html
- Slang build docs: https://shader-slanggithubio-aidanfnv-wip.readthedocs.io/en/latest/external/slang/docs/building.html
- shader-slang crate: https://lib.rs/crates/shader-slang ; community Android build https://github.com/zeozeozeo/slang-android
- rust-gpu spirv-builder: https://docs.rs/spirv-builder/0.10.0-alpha.1/spirv_builder/
- Halide WebGPU: https://halide-lang.org/docs/md_doc_2_web_g_p_u.html
- Arm on `VK_ERROR_DEVICE_LOST`: https://developer.arm.com/community/arm-community-blogs/b/mobile-graphics-and-gaming-blog/posts/diagnosing-vk-error-device-lost-on-mali-gpus-with-vk-ext-device-fault
- wgsl-analyzer: https://github.com/wgsl-analyzer/wgsl-analyzer

Caveats:
- The Slang WGSL notes come from a readthedocs mirror of Slang's docs, not
  shader-slang.org.
- The `ShaderSource::Naga` availability in the Rune fork of wgpu is unverified.
- No vendor documents Android GPU watchdog durations.
