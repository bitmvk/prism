# Plan: built-in tools in Luau, Rust tool hooks retired

Status: agreed with Vivek (2026-12-09). Done: the speed work (items 1–6, "Done" under
Speed), part 1 ("Part 1: done") and part 2 ("Part 2: done"). Every built-in's hooks are in
its `tool.luau`; the Rust hook path is gone.

## Decision

- **Every built-in tool hook moves to `tool.luau`.** Rust stops being an API for writing tool
  hooks. `prism_tools::attach_callbacks` and the "compiled hooks win" rule go away.
- **`Callbacks` stays as the engine's internal seam.** Luau hooks attach through it. Nothing
  outside `prism-luau` builds a `Callbacks` for a tool.
- **Speed:** a small slowdown is acceptable. Slow spots get fixed afterwards, by giving each
  render thread its own VM or by adding a Rust primitive (see below), not by keeping Rust hooks.
- **`lens_warp` and `frame_probe` are exposed to Luau** rather than kept as engine special
  cases:
  - `ctx` gains read-only lens and shading data;
  - a new `probe(p, ctx, img) -> stat` hook runs on the small whole-frame CPU image the engine
    already makes for `FrameProbe`.
- **Where the shared maths lives:**
  - **Rust primitives on `prism`:** only small, stable, general maths whose signatures can
    freeze safely. For example: 3×3 matrix multiply and inverse, linear solve, Bradford
    adaptation, CCT↔xy. Each must validate its input and never panic.
  - **App-provided Luau:** all tool-specific logic, such as the crop and rotate frame, the
    perspective, White Balance's `on_change`, migrates and the mask bake flow. It ships as
    Luau modules the app provides, or inside each tool's own `tool.luau`.
  - **Hot spots:** a primitive moves into Rust later only if profiling shows a Luau hot spot.

## What moves

These are the current `attach_callbacks` arms in `crates/prism-tools/src/lib.rs`:

| Tool | Hooks |
|---|---|
| `builtin.geometry` | inverse, forward, bounds, handles, drag, on_change, migrate |
| `builtin.white_balance` | on_change, migrate |
| `builtin.presence` | halo (already ported in tests), frame_probe (dehaze airlight) |
| `builtin.raw.vignette` | frame_probe, lens_warp, identity, migrate (lensfun, DNG gain maps, estimate) |
| `builtin.mask.subject` (AI mask) | halo, bake, bake_size, identity. The bake calls `prism.ml`; `refine_edges` and two-pass stay behind it in Rust |
| `builtin.mask.brush` | stroke, migrate |
| `builtin.mask.linear`, `builtin.mask.radial` | handles, drag |
| `builtin.mask.feather` | halo |
| `builtin.tone_curve`, `builtin.color_grading` | migrate |

### Lens data

Lens data is app data, so the lookup stays in Rust and its result reaches `ctx`. This covers
the lensfun profile, DNG gain maps and the camera's as-shot data. The vignette maths that
uses them moves to Luau.

## Exactness

- Every port gets a conformance test: the Rust hook and the Luau hook run on the same inputs,
  and the outputs must be identical. Rust's f32 results are reproduced with `prism.f32` or
  the Rust primitives.
- Saved edits must open and render exactly as before. Use the existing render tests, plus
  old records for each tool.
- **Order:** the Rust hooks are deleted only after their port's conformance test passes.

## Speed

Agreed with Vivek on 2026-12-09. This work comes first, so the ports are written against
the final API.

1. **`vector` in the Luau API.** Points, rects, colours, handle positions and probe stats
   become Luau `vector`s instead of tables, e.g. `p.center.x` and `vector.create(x, y, 0)`.
   It's a value type, so there's no allocation per call, and native code uses SIMD for it.
   Nothing with Luau has been released, so this needs no version bump.
2. **Native code generation.**
   - Turn on mlua's `luau-jit` and call `enable_jit(true)`.
   - Test that a native infinite loop still hits the 20 ms and 30 s limits through the
     interrupt callback. Check that it runs on arm64 Android, and measure the size it adds
     to `libprism_android.so`.
3. **Type annotations.**
   - The built-in `tool.luau` files annotate their hook parameters, so native code can skip
     type checks.
   - The app ships a type definition file for `prism`, `ctx` and the hook signatures, so
     authors get completion and errors in luau-lsp.
4. **Compiler optimisation level 2, debug level 1,** so error lines stay right.
5. **Less conversion per call:**
   - keep each instance's params table between calls and update only the params that
     changed;
   - read-only hooks (`halo`, `bounds`, `identity`, `probe`) skip the write-back check.
6. **One VM per render thread**, instead of one VM per package behind a `Mutex`.
7. **Later, if startup is slow:** compile `tool.luau` to bytecode once at install and load
   that.

### Done (2026-12-09)

Items 1–6 are in (branch `luau-speed`). What the code settled:

- **Vectors.** Points are `vector.create(x, y)` (z is 0, ignored coming back), colours,
  ranges, wheels and ellipse shapes 3-vectors, `ctx.source_size` a vector. A rect is
  `{min = vector, max = vector}` rather than `vector4` (which would make every vector four
  wide and name `x1` `.z`) or a packed `vector(x0, y0, x1)` plus a number. `matrix3` rows
  and `as_shot` stay numbers: they are f64, and vectors are f32. Vector components read as
  f32, so `p.tone.x == 0.1` is false; `prism.f32(0.1)` matches.
- **Native code.** mlua's `luau-jit`; the interrupt fires at loop back edges in native
  code, so the 20 ms, 30 s and cancel limits hold (`native_loops_still_stop`).
  `prism_luau::native_code()` says whether this CPU gets it, and the first VM logs when it
  doesn't; Luau interprets anything it can't compile, including when the system refuses
  executable memory (Luau maps pages writable, then executable, never both). Untested on a
  phone yet. It adds about 650 KB to `libprism_android.so` (51.7 → 52.4 MB).
- **Types** are `docs/formats/prism.d.luau`, for luau-lsp.
- **Compiler:** optimisation 2, debug 1, type info for all functions.
- **Less conversion.** Read-only hooks (all but `drag`, `stroke`, `on_change`, `migrate`,
  `bake`) get one frozen params table per VM, updated key by key; `ctx` is cached per VM
  while its values, lens/shading/warp `Arc`s and `ToolData` are unchanged. The hook seam
  carries no instance id, so the cache is per VM and compares values: alternating
  instances stay correct and only cost a fuller update.
- **VMs per thread:** up to 4 per package (`MAX_VMS`), made on a thread's first call; a
  thread gets back the VM it used last. Top-level state is per VM.
- **`bake_params`** in `tool.toml` (added on the way, see tool-sources-luau.md section 12).

Desktop numbers (`crates/prism-tools/tests/luau_bench.rs`, release, this PC), per call:

| Step | handles | drag | halo | halo, 4 threads | bake loop, 1 MP |
|---|---|---|---|---|---|
| Baseline | 30.6 µs | 19.9 µs | 14.1 µs | 19.8 µs | 172 ms |
| Vectors | 18.0 | 11.7 | 11.3 | 18.2 | 178 |
| O2 | 17.6 | 11.3 | 11.2 | 18.0 | 155 |
| Native code | 17.5 | 11.2 | 11.0 | 17.8 | 88 |
| Params and ctx reuse | 9.9 | 7.0 | 1.8 | 3.2 | 97 |
| VM per thread | 10.1 | 7.3 | 2.1 | 0.68 | 91 |

With `ctx` changing every call the halo takes 6.7 µs against 2.1 µs: building `ctx`'s
three tables costs about 4.6 µs, so table creation through mlua is the next thing to
profile, along with converting what `handles` returns.

### Measuring

- Measure before and after: a crop drag, a full render with Geometry on, and a White Balance
  slider drag. Do it on desktop and on the phone.
- Report the numbers. They don't gate the work, but they say what to optimise next.

## Part 1: done (2026-12-09)

### API additions

All typed in `docs/formats/prism.d.luau` and documented in `docs/formats/tool-luau.md`.

- **`probe(p, ctx, img: Image?) -> ({number}, {number}?)`**: the stat (1–4 numbers, the rest 0)
  and optional data (up to 65536 numbers). It runs on the engine's small whole-frame image
  (long edge ≤ 128 px). `img` is nil when the frame wasn't needed. A failed or malformed
  probe counts as none.
- **`probe_needed(p, ctx) -> boolean`**: whether the engine should develop the frame for
  `probe`. If absent, it is always true; it is refused without `probe`. It stays a separate
  hook because the engine must decide before developing the frame, so it can't be folded
  into `probe`'s return.
- **Lens data in `ctx`**, read-only and lazy: it is converted and frozen on first read.
  - `ctx.lens`: camera and lens make and model, focal length, f-number, crop factor.
  - `ctx.lens_profile`: `{lens, k = vector, imported}`, from the app's lensfun lookup
    (`prism_tools::luau_app`).
  - `ctx.shading`: the DNG gain maps, `{period, grids = {{points, origin, spacing, gains}}}`.
  - `lens_warp` is deferred to part 2 (Geometry and RAW Vignette need it).
- **Maths on `prism`**: `mat3_mul(a, b)`, `mat3_inverse(m) -> Matrix?`, `solve3(a, b) ->
  {number}?`, `bradford(fx, fy, tx, ty) -> Matrix`, `cct_to_xy(kelvin, tint) -> (x, y)`,
  `xy_to_cct(x, y) -> (kelvin, tint)`.
  - They are f64, and match the app's Rust.
  - A wrong shape or a non-finite number raises an error naming the argument.
  - A singular matrix gives nil.
  - `Mat3::solve` moved into prism-core for this.

### Ports and conformance

Each tool's `tool.luau` is in `crates/prism-tools/tools/`, and its `tool.toml` has
`[luau] api = 1`. The Rust hooks are out of `attach_callbacks`. They are kept, test-only, in
`crates/prism-tools/src/reference.rs`. The conformance tests in
`crates/prism-tools/src/conformance.rs` run both on random and edge inputs (NaN, ±0, inf,
huge, rounding edges) and compare f32-exact.

| Tool | Hooks | Result |
|---|---|---|
| presence | halo, probe, probe_needed | exact; probe on sizes up to 128×128 with special values |
| mask/feather | halo | exact |
| mask/linear | handles, drag | exact |
| mask/radial | handles, drag | exact, except 62 of 3000 angles compared to 1e-3 (see below) |
| mask/brush | stroke, migrate | exact; a v1 edit opens and masks the same (`tests/masks.rs`) |
| tone_curve | migrate | exact |
| color_grading | migrate | exact |
| white_balance | on_change, migrate | exact |

### Speed

Per call, release build on this PC. The first group comes from the `conformance::timings` test, the
second from `tests/luau_bench.rs`.

| Hook | Rust | Luau |
|---|---|---|
| white_balance on_change | 55 ns | 5.9 µs |
| radial handles | 149 ns | 22.8 µs |
| radial drag | 117 ns | 10.9 µs |
| brush stroke move, 100 points | 0.59 µs | 51 µs |
| brush stroke move, 1000 points | 1.2 µs | 268 µs |
| brush stroke move, 10000 points | 8.2 µs | 2.6 ms |
| presence probe, 128×85 | 0.39 ms | 3.8 ms |
| presence probe, 128×128 | 0.62 ms | 5.8 ms |
| color grading migrate v1 | 12.9 µs | 0.93 ms |

| Step | handles | drag | halo | halo, ctx changing | halo, 4 threads | bake loop, 1 MP |
|---|---|---|---|---|---|---|
| Part 1 | 9.95 µs | 7.09 µs | 1.52 µs | 5.91 µs | 0.60 µs | 33 ms |

The halo and bake rows got faster with the interrupt counter below. The bake loop went from
91 to 33 ms.

### Deviations and findings

- **Host types.** The compiler takes a type name it doesn't know for userdata. Native code
  checks annotated arguments on entry and runs the whole function interpreted on a
  mismatch, so every hook typed `ctx: Ctx` ran about 2× slower. Fix: `HOST_TYPES` declares
  `prism.d.luau`'s types to the compiler, and a test keeps the list in step.
- **Interrupt.** Luau calls it at every loop back edge. It now checks the clock and the
  cancel flag only every 256th call, which costs at most a few µs of lateness.
- **Load timing.** Compiling and native codegen no longer count against the top level's
  20 ms. Under a loaded test run they pushed the built-ins over it.
- **Stroke points convert in bulk.** A stroke hook gets every point on each move. Through
  mlua a point cost about 3.6 µs, so a Luau helper now packs and unpacks them through an f32
  buffer. That took a move with 1000 points from 3.38 ms to 0.27 ms. The cost still grows
  with the points in the mask.
- **Radial and glibc.** glibc's `sinf`/`cosf` are not correctly rounded (about 1.3% of
  inputs). Where Rust's result isn't the correctly rounded one, Luau (f64 then rounded)
  can't match it. The test compares exactly where it is, and to 1e-3 elsewhere.
- **WB doesn't use the maths primitives.** Its hooks only copy as-shot values. The
  primitives are for Geometry and RAW Vignette in part 2.
- **Open: the probe's speed.** The probe is about 10× Rust and runs on every Dehaze slider
  step, because the probe cache keys on the params. On a phone it may come near the 20 ms
  limit at 128². Options:
  - a longer probe limit;
  - a Rust min-filter primitive;
  - an interrupt that costs nothing (`set_interrupt` plus a watchdog);
  - re-probing only for the params the probe reads.

## Part 2: done (2026-12-09)

### API additions

All typed in `prism.d.luau` and documented in `tool-luau.md`. `LUAU_API` stays 1.

- **`probe_params = ["key", ...]`** in `tool.toml`, like `bake_params`: each key a param of
  the tool, listed once, and refused without a `probe` hook. The probe cache keys on the
  listed params only, plus `probe_needed`'s answer, which is now asked on every walk.
- **`prism.min_filter(img, radius) -> Image`**: each channel's minimum over the
  `(2r + 1)²` square, cut at the edges; NaN counts as +infinity. Two passes of a running
  minimum (monotone deque), so its cost doesn't grow with `radius`.
- **`probe` gets 100 ms** (`PROBE_TIME`) instead of 20 ms, 16 MB for images, and
  `prism.blob`, the helpers and `rows`/`set_row` (they were bake-only).
- **`stroke(p, ctx, ev) -> (Stroke | StrokePoint)?`**: what to add, not the whole param.
  A stroke starts a new one, a point goes on the end of the last stroke, nil adds nothing.
  The app owns the strokes: `p` is read-only and lacks them, so a move costs the same at
  any mask size. A tool with `stroke` needs exactly one top-level `strokes` param.
- **`lens_warp(p) -> {distortion: boolean?, chromatic_aberration: boolean?}`**, a missing
  field false. It takes only `p`: the engine asks it before developing, without a `ctx`.
- **`ctx.lens_warp`**: `{centre = vector, ratios = {red, green, blue}}`, the correction the
  develop applies (`LensWarp`'s model; `LensWarp::centre` and `ratios` are now public).
  Geometry's Constrain crop ports `LensWarp::covers` on top of it.
- **`prism.ml`**: `quality = "balanced"`; `refine = true` runs the app's refinement (two
  passes, matting, by the mask settings) and returns the mask at its own size;
  `prism.ml.input_size(opts)` gives the input long edge, usable in `bake_size`.

### Ports and conformance

| Tool | Hooks | Result |
|---|---|---|
| geometry | inverse, forward, bounds | exact where Rust's `sinf`/`cosf`/`exp2f` are correctly rounded; 609 of 4000 random params compared to 1e-3 |
| geometry | handles, drag | exact (3000 params × 6 ids × 4 positions) |
| geometry | on_change | exact where the maths is; 577 of 3000 to 1e-3, of which 19 Guided Upright solves to 1e-2 or to the same guide cost |
| geometry | migrate | exact, v1–v6 |
| presence | probe (now `min_filter`) | exact, as in part 1 |
| mask/brush | stroke (new API) | exact |
| raw/vignette | probe, probe_needed | exact for the shading and lens profile paths; the estimate exact in 353 of 362, the rest to 1e-4 |
| raw/vignette | lens_warp, identity, migrate | exact |
| mask/subject | halo, identity, bake | exact, every refinement setting × with and without matting files |
| mask/subject | bake_size | exact for an installed model (see deviations) |

Old records: Geometry v1–v5 and RAW Vignette v1 go through both `migrate`s
(`geometry_migrate`, `vignette_switches_and_migrate`); the render tests in
`crates/prism-tools/tests` (geometry, lens_warp, vignette_correction, ai_mask, masks) pass
unchanged on the Luau hooks.

The Rust hooks are test-only now:

- Geometry's in `reference.rs`. The maps they share with the app's Crop & Rotate helpers
  (`GeomParams`, `effective_crop`, `covers_crop`, `geometry_crop_view`, ...) stay in
  `lib.rs`, so that maths exists twice, in Rust for the app's view and in Luau for the hooks.
- RAW Vignette's (`frame_probe`, `estimate`, ...) and the AI mask's (`halo`, `bake`,
  `bake_size`, `unbaked`) are `#[cfg(test)]` in place, next to their unit tests and the
  helpers the app still uses (`source`, `encode_gain_map`, `MaskModels::mask`).

### Speed

`conformance::timings`, release, this PC, per call:

| Hook | Rust | Luau |
|---|---|---|
| brush stroke move, 100 points | 0.26 µs | 5.4 µs |
| brush stroke move, 1000 points | 0.68 µs | 5.3 µs |
| brush stroke move, 10000 points | 4.9 µs | 5.3 µs |
| geometry inverse, per point | 2.4 µs | 3.8 µs |
| geometry forward, per point | 2.4 µs | 3.9 µs |
| geometry crop drag (handles + drag) | 5.0 µs | 82 µs |
| geometry on_change, Constrain fit | 13 µs | 106 µs |
| geometry on_change, Guided Upright worst case | 0.55 ms | 4.0 ms |
| vignette probe, estimate, 128×85 | 0.66 ms | 10.8 ms |
| presence probe, 128×85 | 0.39 ms | 1.17 ms (3.8 ms in part 1) |
| presence probe, 128×128 | 0.62 ms | 1.76 ms (5.8 ms in part 1) |

The map rows include reading the params (`GeomParams::new` in Rust, `geom` in Luau), as
the renderer calls them.

### Deviations and findings

- **Presence's `probe_params` is `[]`, not its Dehaze params.** Its only param is the
  `presence` struct, so a key list can't single out Dehaze. Its `probe` reads no params and
  its `probe_needed` reads Dehaze; with `probe_needed`'s answer in the cache key, `[]`
  re-probes exactly when Dehaze turns on or off.
- **Geometry hit the 20 ms hook limit.** A Guided Upright solve that runs all 64
  iterations under strong Distortion, then the Constrain fit, took over 20 ms. The script
  worked out the transform's sines and crop per point; it now does so once per transform
  (`warp_of`, `map_of`), with the same f32 values. The worst case found is 4 ms here, so
  about 12–20 ms on a phone: close to the limit. No Rust primitive added. Afterwards
  `on_change` got 100 ms (`ON_CHANGE_TIME`), like `probe`: it runs once per edit, not per
  frame. The other hooks keep 20 ms.
- **Guided Upright and glibc.** The solve tries offsets of its own, so Rust's 1-ulp-off
  `sinf` can steer it elsewhere when the problem is ill-conditioned (guides that disagree,
  a long lens that leaves the keystone nearly free). The test then holds the two answers to
  1e-2, or to the same guide cost.
- **Nested defaults on write-back.** Luau's write-back fills a missing struct field with
  its default (a guide's `enabled`, `geometry.constrain`), where the Rust hooks left it
  out. Both read the same, so the tests give every field.
- **AI mask, uninstalled model.** `bake_size` returns 1024 where Rust returned 1024 × the
  refinement's factor; the bake then fails either way. Without the app's models, the bake
  fails with "no subject model installed" instead of "AI masks are not available here".
- **RAW Vignette's estimate** takes `ln`, `exp` and `atan2` (glibc's f32 ones are not
  always correctly rounded), so it matches to 1e-4 where they aren't.
- **`requires.app`** stays in the index format, optional, carried over between releases
  and set by hand; nothing sets it automatically any more.

## Side effects

- **Packaging:** `scripts/package-tools-hooks.txt` and the `requires.app` pinning for
  changed Rust hooks go away. Built-ins update through the default source like any other
  tool.
- **Docs:** `docs/formats/tool-luau.md` documents `probe`, the lens data in `ctx` and the
  `prism` primitives. The tool-sources plan drops its "built-ins keep Rust hooks" text.
- **Versions:** `LUAU_API` and `PACKAGE_VERSION` stay at 1 and 2, because neither has been
  released with Luau yet.
