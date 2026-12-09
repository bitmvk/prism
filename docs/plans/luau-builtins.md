# Plan: built-in tools in Luau, Rust tool hooks retired

Status: agreed with Vivek (2026-12-09). The speed work below (items 1–6) is done (see
"Done" under Speed). The ports come in two parts: part 1 is done (see "Part 1: done"),
part 2 (Geometry, RAW Vignette, the AI mask bake, deleting the Rust hook path, packaging)
is next. No release until this is done.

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

## Side effects

- **Packaging:** `scripts/package-tools-hooks.txt` and the `requires.app` pinning for
  changed Rust hooks go away. Built-ins update through the default source like any other
  tool.
- **Docs:** `docs/formats/tool-luau.md` documents `probe`, the lens data in `ctx` and the
  `prism` primitives. The tool-sources plan drops its "built-ins keep Rust hooks" text.
- **Versions:** `LUAU_API` and `PACKAGE_VERSION` stay at 1 and 2, because neither has been
  released with Luau yet.
