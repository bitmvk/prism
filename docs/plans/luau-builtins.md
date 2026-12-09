# Plan: built-in tools in Luau, Rust tool hooks retired

Status: agreed with Vivek (2026-12-09). Not started. It starts after the bake-in-the-editor
work lands. No release until this is done.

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
