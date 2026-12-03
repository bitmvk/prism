# Masking: how shipping editors do it, and what Prism should adopt

Research note (2026-12-02). Scope: brush storage and live performance, mask combination,
range masks, gradient handles, Lightroom Mobile's mask UI, and coordinates under crop/geometry.
Only claims checked against source code or official documentation are stated as fact;
anything inferred or unverified is marked **[unverified]**.

External sources are pinned to the commits read on 2026-12-02:

- darktable `0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2`
- ART `86f4169aa2fe501b41731c4703b7b49b65e5d82f`
- RawTherapee `ed85e6628fdc7a7ef305cb8c32c7075f70111abf`
- Krita `48cda74ed10f543120232b3dacacdffc70c6bbdf`
- GIMP `5218e1c69006dfbb1ae5be40df6c6c8c44c0e750`

Prism was read at `cb676dd` plus the checkout's current uncommitted work; the mask data
model and shaders were not modified by the other agents. Adobe's help pages were read through
Internet Archive snapshots because `helpx.adobe.com` blocks direct fetches; the canonical links
are given below.

---

## 0. Prism today (verified)

Code line references and the state described here are from before the mask engine work
(cf7617c).

| Capability | Where |
| --- | --- |
| A `MaskStack` is a ministack: `out = mix(input, entries(input), mask * opacity)`; its entries see the full input image | [edit.rs:1-4](../../crates/prism-core/src/edit.rs), [exec.rs:1130-1175](../../crates/prism-core/src/exec.rs) |
| `Mask` = ordered `layers` + ordered `modifiers` + one whole-mask `invert` | [edit.rs:97-103](../../crates/prism-core/src/edit.rs) |
| A layer is `{ source: Instance, combine: Add/Subtract/Intersect, density }` | [edit.rs:81-95](../../crates/prism-core/src/edit.rs) |
| Combine is `add=max(a,b)`, `subtract=a*(1-b)`, `intersect=a*b`; `b` is pre-multiplied by `density` | [internal.rs:133-158](../../crates/prism-core/src/internal.rs) |
| Layers start from an empty mask (`a = 0`, `has_a` false): a first Add layer is the mask, a first Subtract or Intersect leaves it empty (corrected 2026-12-02; this row first said the first layer seeds the accumulator regardless of its `combine`) | [exec.rs:1095-1099](../../crates/prism-core/src/exec.rs), [internal.rs:146-148](../../crates/prism-core/src/internal.rs) |
| `invert` is applied once, at `mask_mix`, after every layer and modifier; stack opacity multiplies the result | [exec.rs:1157-1172](../../crates/prism-core/src/exec.rs) |
| Mask layers are evaluated on the mask stack's **input** frame, before the ministack's entries run | [exec.rs:1069-1082](../../crates/prism-core/src/exec.rs) |
| No separate mask-result cache: `eval_mask` allocates new `R32Float` textures and re-runs each layer on every render that invalidates the masked entry. The normal prefix cache starts at the masked stack entry, so it does not save mask work within a drag; editing an inner entry also changes the masked entry's hash, so the mask re-runs even when its own layers did not change | [exec.rs:1069-1128](../../crates/prism-core/src/exec.rs) |
| Brush strokes are vectors in the edit record: `Stroke { points, radius, hardness, flow, erase }` | [params.rs:240-254](../../crates/prism-core/src/params.rs) |
| Dabs are generated CPU-side at **¼ radius spacing**; each dab carries `flow * pressure`; radius and hardness are constant per stroke | [wgsl/mod.rs:319-352](../../crates/prism-core/src/wgsl/mod.rs) |
| The brush shader loops over every dab for every pixel of the rendered tile, with no spatial culling | [brush/shader.wgsl:1-10](../../crates/prism-tools/tools/mask/brush/shader.wgsl) |
| Existing mask tools: brush, linear, radial, luminance range, color range, feather | [tools/mask/](../../crates/prism-tools/tools/mask) |
| Range masks are live at the stack position: a test brightens the image *below* a luminance mask and the selection changes | [pipeline.rs:317-356](../../crates/prism-tools/tests/pipeline.rs) |
| Post-geometry masks use the post-geometry (output) frame; the test sets a radial center in output coordinates | [geometry.rs:685-740](../../crates/prism-tools/tests/geometry.rs) |
| `Engine::freeze_mask` can bake a ministack's mask into an `R32Float` blob and replace it with `core.bitmap_mask`; this is destructive and full-resolution | [engine.rs:2107-2150](../../crates/prism-core/src/engine.rs) |
| `Engine::probe` can sample the image immediately before an instance, including a mask stack | [engine.rs:166-170](../../crates/prism-core/src/engine.rs), [engine.rs:2004-2030](../../crates/prism-core/src/engine.rs) |
| `Engine::handles` / `screen_to_tool` map a tool's handles through later geometry to the final frame | [engine.rs:187-198](../../crates/prism-core/src/engine.rs), [engine.rs:2189-2225](../../crates/prism-core/src/engine.rs) |
| The Android app has **no mask UI yet**: no `MaskStack` construction in the app, mask tools are filtered out by `addable` (they output `Mask`, not `Image`) | [lib.rs:4505-4513](../../crates/prism-android/src/lib.rs) |
| The Android on-canvas overlay only collects `Point` and `Rect` params; it does not use `Engine::handles` or `HandleShape::Ellipse/Line` | [widgets.rs:2930-3006](../../crates/prism-android/src/widgets.rs), [widgets.rs:3008-3025](../../crates/prism-android/src/widgets.rs) |
| There is no undo/history system in core or app | no `undo` in `crates/prism-core` or `crates/prism-android` |

Changed since this table was written (2026-12-02): mask layers are cached and brush dabs are
rasterized in chunks on top of the cached result, `MaskLayer.invert` and `Engine::render_mask`
exist, and the feather modifier no longer cuts off radii above 42 render px.

Two consequences worth stating up front (both as of the table; the first is no longer true):

1. The brush's cost is `O(rendered pixels × total dabs)`, and the dab list grows with the
   whole stroke. A small brush on a long stroke is the worst case. There is no incremental
   rasterization and no per-stroke cache.
2. Range masks are **position-dependent by design**: moving the mask stack up or down changes
   what they see. This is the same model as darktable/ART, but it must be explained in the UI.

---

## 1. Brush storage and speed

### 1.1 What editors store

| Editor | Stored form | Rasterization model |
| --- | --- | --- |
| darktable | Vector brush path: control points plus per-point `density`, `hardness`, feather border. Not dabs. ([masks.h:277-286](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks.h#L277-L286)) | Fills a falloff along the path's border segments, taking `max()` into the buffer, limited to the requested ROI and scale. ([brush.c:3201-3368](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/brush.c#L3201-L3368)) |
| ART | Vector dabs: position, radius, a strength scalar (stored as `opacity`, used as hardness by the rasterizer), and an `erase` flag; the GUI interpolates new dabs along pointer movement at roughly **0.3 × radius** spacing. ([procparams.h:225-252](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/procparams.h#L225-L252), [maskspanel.cc:761-830](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/gui/maskspanel.cc#L761-L830)) | Rebuilds the drawn mask for the requested ROI from all dabs: stamps a disk per dab, tracks pixels already touched in the current brush "epoch" so overlaps do not double-apply, then smooths/feathers. ([masks.cc:395-590](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L395-L590)) |
| Krita | Raster paint device, tiled. Brush strokes are not retained as editable vectors. | Dabs are generated at spacing and rendered asynchronously into tiles; dirty rectangles are composited. ([kis_brushop.cpp:207-360](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/plugins/paintops/defaultpaintops/brush/kis_brushop.cpp#L207-L360)) |
| GIMP | Raster drawable; a layer mask is a `GimpChannel` the same size as its layer. ([gimplayermask.c:258-282](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/core/gimplayermask.c#L258-L282)) | `gimp_brush_core_interpolate` emits dabs along the segment; `gimp_paint_core_paint` paints progressively into the drawable; undo is the painted bounding rect. ([gimpbrushcore.c:448-630](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimpbrushcore.c#L448-L630), [gimppaintcore.c:311-500](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimppaintcore.c#L311-L500)) |
| Lightroom / Lightroom Classic | Adobe does not document brush storage. The UI only offers erase/add after the fact, not per-stroke editing. **[unverified]** | Not documented. |
| Capture One | Brush masks are pixel-based; gradients and Luma Range stay parametric until rasterized. ([Editing the Linear Gradient Mask](https://support.captureone.com/hc/en-us/articles/360002626538-Editing-the-Linear-Gradient-Mask), [Editing the Luma Range Mask](https://support.captureone.com/hc/en-us/articles/360002622897-Editing-the-Luma-Range-Mask)) | Raster mask; brush/refine operations that need pixels rasterize the parametric mask. |
| Prism | Vector dabs (see above) | One shader invocation per pixel loops over all dabs; no cached mask texture. |

The important split is not "vector vs bitmap" as a storage ideology; it is **source of truth
vs display raster**. darktable, ART and Prism keep vectors because they are compact,
resolution-independent and cheap to make undoable. Krita and GIMP keep rasters because a paint
program needs arbitrary pixel operations and fast random access. Both camps cache a raster
for display.

### 1.2 Dab spacing

- **Prism:** `spacing = radius * 0.25`, so four dabs per radius, sixteen per diameter. This is
  a dense spacing; with `flow` near 1 a soft brush saturates quickly.
- **ART:** movement is resampled at about `0.3 * radius`; radius can interpolate between the
  previous and current pressure-derived size. ([maskspanel.cc:788-816](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/gui/maskspanel.cc#L788-L816))
- **GIMP:** spacing is a user setting expressed relative to the brush size; dynamic spacing
  can stretch it up to 200%. ([gimpbrushcore.c:526-556](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimpbrushcore.c#L526-L556))
- **Krita:** `KisSpacingInformation` stores distance spacing as a fraction of the brush size
  and allows it to vary along the stroke (for example with pressure). ([kis_spacing_information.h:13-69](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/libs/image/kis_spacing_information.h#L13-L69))

For a mask brush, spacing is a quality/performance knob, not a fixed law. 20–30% of radius is
the common range; Prism's 25% is reasonable. The performance problem is not the spacing; it
is re-evaluating every dab at every pixel on every frame.

### 1.3 Incremental rasterization and caching

- **Krita** is the clearest example of a responsive dab pipeline. `KisBrushOp` puts dabs on a
  queue (`KisDabRenderingQueue::addDab`), renders them on worker threads, and flushes dirty
  rectangles on an adaptive timer bounded by **10–100 ms**, chosen from the measured dab cost
  so the UI does not hiccup. ([kis_brushop.cpp:207-360](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/plugins/paintops/defaultpaintops/brush/kis_brushop.cpp#L207-L360), [KisDabRenderingQueue.cpp:127-184](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/plugins/paintops/defaultpaintops/brush/KisDabRenderingQueue.cpp#L127-L184))
- **GIMP** paints into a canvas buffer and copies only the changed region into the drawable;
  at stroke end it copies the old pixels of the painted bounding rect for undo, not the whole
  layer. ([gimppaintcore.c:311-500](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimppaintcore.c#L311-L500), [gimppaintcore.c:511-700](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimppaintcore.c#L511-L700))
- **darktable** avoids whole-frame work by computing the brush's area and rendering only the
  intersecting ROI; a shape completely outside the ROI costs nothing. ([brush.c:3252-3368](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/brush.c#L3252-L3368))
- **ART** does not keep a per-stroke raster cache: `generate_drawn_mask` rebuilds the drawn
  mask for the requested ROI from the stroke list whenever the mask is needed. It is simple
  and deterministic, but it is the model Prism currently follows and it does not give
  interactive feedback on a phone. ([masks.cc:395-590](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L395-L590))

### 1.4 Undo and full-resolution export

- **ART** gets per-stroke undo almost for free: on press it records `strokes.size()`, and undo
  truncates the vector back to that count. ([maskspanel.cc:524-531](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/gui/maskspanel.cc#L524-L531), [maskspanel.cc:736-750](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/gui/maskspanel.cc#L736-L750))
- **Krita** uses a transaction memento per stroke and one undo macro per stroke; the paint
  device's tile history does the rest. ([kis_transaction_data.cpp:89-180](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/libs/image/kis_transaction_data.cpp#L89-L180))
- **GIMP** stores the pre-stroke pixels of the painted rectangle and groups the whole stroke
  into one undo step. ([gimppaintcore.c:511-700](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/paint/gimppaintcore.c#L511-L700))
- **Export:** vector editors re-rasterize at export resolution (darktable through the pipe's
  ROI/scale; ART through the `scale` argument to `generateMasks`; Prism at `scale = 1.0`
  because the strokes live in `Pt`). Bitmap editors keep the mask at image resolution, so
  zoom never changes it. Upscaling a painted preview mask for export would soften edges and
  is the wrong trade for a photo editor.

### 1.5 Flow, density, and overlapping dabs

Prism, from [brush/shader.wgsl:1-10](../../crates/prism-tools/tools/mask/brush/shader.wgsl):

```text
w = flow * (1 - smoothstep(hardness, 1, d))
paint:  c = c + (1 - c) * w
erase:  c = c * (1 - w)
```

All strokes in a layer are processed in one pass, in order. Dabs within one stroke and dabs
across strokes therefore accumulate the same way; there is no per-stroke reset. `density` is
not a brush property in Prism; it is the layer's combine strength. `MaskStack.opacity` is a
second global multiplier at mix time.

Adobe's official wording is the clearest statement of intent: **Flow** "controls the rate of
application of the adjustment"; **Density** "controls the amount of transparency in the
stroke." ([Lightroom Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html),
[Lightroom desktop masking](https://helpx.adobe.com/lightroom-cc/using/masking.html)) Adobe
does not document whether Density resets per stroke or per mask component. **[unverified]**
Krita separates the two levels explicitly: the paintop opacity is applied to the painter
(stroke-level) while each dab carries opacity and flow. ([KisOpacityOption.cpp:29-40](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/plugins/paintops/libpaintop/KisOpacityOption.cpp#L29-L40),
[kis_brushop.cpp:103-150](https://github.com/KDE/krita/blob/48cda74ed10f543120232b3dacacdffc70c6bbdf/plugins/paintops/defaultpaintops/brush/kis_brushop.cpp#L103-L150))

ART takes a different route: it deduplicates pixels per brush-parameter epoch, so overlapping
dabs in one pass do not darken the same pixel twice; changing erase or hardness (or a
zero-radius stroke) starts a new epoch. A size change rebuilds the dab buffer but does not
reset the touched-pixel set. ([masks.cc:405-490](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L405-L490))
darktable's brush is a shape, not an accumulation brush: it takes the maximum falloff along
the path, so overlapping segments do not build density. ([brush.c:3083-3122](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/brush.c#L3083-L3122))

**For Prism:** the current model is a build-up brush (flow per dab, no per-stroke density
cap) plus a layer density at combine time. That is coherent, but it is not Lightroom's Flow/Density pair. If
the UI exposes a "Density" slider, it must either be documented as layer strength or a real
per-stroke cap must be added to the brush.

### 1.6 What gives smooth live brushing on a phone GPU

The code and docs above point to one architecture, not a faster version of the current shader:

1. **Keep the vector list as the source of truth.** It is small, undoable, and re-rasterizes
   at export resolution.
2. **Maintain a persistent mask texture for display.** On each input segment, stamp only the
   swept capsule/dabs with alpha blending (`dst = dst + (1 - dst) * src_alpha` for build-up,
   or max for a uniform pass). Do not re-run the whole dab list per pixel.
3. **Track a dirty rectangle per segment and scissor the stamp.** This is Krita's dirty-rect
   flush and darktable's ROI idea applied to a GPU target.
4. **Render the in-progress stroke at preview resolution** (or half of it) and run one
   full-resolution pass when the stroke ends. Krita's adaptive 10–100 ms flush is the
   latency budget analogue; the GPU version should submit on vsync and never block on readback.
5. **Cache the committed prefix.** A texture holding all strokes before the current one means
   undo of the current stroke is just a restore of the previous texture (or a replay of the
   last stroke into a scratch target). One undo record per stroke is enough.
6. **Avoid CPU→GPU dab expansion per frame.** Keep the dab buffer stable and append; only the
   new segment's dabs need to be uploaded. The current code re-serializes all dabs whenever
   the brush params change ([wgsl/mod.rs:403-410](../../crates/prism-core/src/wgsl/mod.rs)).
7. **Cull by tile.** A long stroke that leaves the viewport should cost nothing outside its
   bounding box; the current shader computes `distance()` for every dab at every pixel.

This is an engineering recommendation, not a claim that Lightroom uses this exact pipeline.
Adobe's implementation is closed. **[unverified]**

---

## 2. Eraser vs subtract layers, ordering, invert, duplicate, intersect

### 2.1 What editors expose

| Editor | Erase | Subtract | Ordering | Per-component invert | Whole-mask invert | Duplicate |
| --- | --- | --- | --- | --- | --- | --- |
| Lightroom Classic | Brush `Erase` | `Subtract` in the Masks panel with any tool | Masks panel supports drag-and-drop within/between groups; Option/Ctrl-drag copies ([masking](https://helpx.adobe.com/lightroom-classic/help/masking.html)) | Yes: `Invert Mask` on a component | Yes: `Invert Mask` on the mask/group | `Duplicate`, `Duplicate and Invert Mask` |
| Lightroom mobile | Eraser tool | `Subtract from` | Component list under the mask group | Yes: per-component `Invert` icon | Yes: long-press group → `Invert Mask`; Adobe implements it by inverting the first component and toggling Add/Subtract on the rest | `Duplicate`, `Duplicate & Invert Mask` ([manage masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/manage-masks-in-lightroom.html)) |
| darktable (flexi masks) | No eraser tool; use a difference/subtract member | Group operator `difference`, or a member with `INVERSE` | One ordered operator per group; members fold left; members can be nested and reordered | Yes: member `INVERSE` before combining | Yes: group `OP_INVERT`, after refinement, then group opacity ([data model](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/dev-doc/masks_data_model.md#L142-L175), [group.c:1001-1200](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/group.c#L1001-L1200)) | `dt_masks_form_duplicate` |
| Capture One | Eraser, Magic Eraser | `Combine Masks > Subtract` with any mask type | Combined group counts as one layer; gradients/Luma stay dynamic | `Invert Mask` per layer | Same action on the layer | `Duplicate Selected Layer`, copy mask from another layer ([overview](https://support.captureone.com/hc/en-us/articles/360002601658-Overview-of-Layers-and-Masks), [combine](https://support.captureone.com/hc/en-us/articles/31021514753053-Combine-Masks)) |
| ART | Erase strokes inside a drawn mask | Drawn mask mode `INTERSECT`; no separate subtract layer | Components multiply within a mask; drawn strokes have their own add/erase | No per-component invert; mask-level `inverted` | Yes: mask `inverted` at the end ([masks.cc:1069-1590](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1069-L1590)) | Copy/paste mask |
| Prism | Brush `erase` flag (per stroke) | `Combine::Subtract` (per layer, any mask tool) | `layers` list order; first layer seeds regardless of combine | No | Yes: `Mask.invert`, after modifiers | No helper |

### 2.2 The semantic differences that matter

**Eraser is local; subtract is global.** Prism's eraser is a property of a brush stroke. It
only removes coverage produced by earlier dabs in that same brush layer, because the layer's
shader starts at `c = 0` and folds every stroke in the layer. A `Subtract` layer removes from
the accumulator built by *all* previous layers, and can use any mask tool (radial, luminance,
color), not just the brush. They are not interchangeable, and the UI should not present them
as two names for the same thing.

**Subtract/intersect make order matter.** Add is `max`, which is commutative; subtract and
intersect are not. In Prism the list is folded in order ([exec.rs:1072-1109](../../crates/prism-core/src/exec.rs)).
darktable makes this explicit by giving each group a single ordered operator (max, screen,
min, product, sum, difference, exclusion) and folding members left to right; changing operator
changes the grouping, and the data model doc explains why a run of members with changing
operators becomes nested groups. ([data model, Operators](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/dev-doc/masks_data_model.md#L142-L175))

**The first Prism layer ignores its combine mode.** `has_a` is false for the first layer, so
the shader writes `b` (times density) into the accumulator. A first layer set to `Subtract`
or `Intersect` therefore behaves like `Add`. This is a sharp edge: either the UI should force
the first layer to Add, or the engine should define `Subtract` from an empty mask as empty
(and `Intersect` as empty) and show that in the UI. The current tests only exercise a first
`Add` layer ([pipeline.rs:259-315](../../crates/prism-tools/tests/pipeline.rs)).

**Whole-mask invert is not the same as inverting components.** Prism's `invert` is a single
`1 - m` after modifiers ([exec.rs:1157-1176](../../crates/prism-core/src/exec.rs)). Adobe's
mobile group invert is a UI transformation: invert the first component and toggle the
remaining components' Add/Subtract modes ([manage masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/manage-masks-in-lightroom.html)).
Adobe's description is a component-level convention, not a promise that group invert equals
`1 - final mask` for every add/subtract tree. Prism should keep the simple `1 - final mask`
definition, and if it adds per-layer invert, define group invert as the complement of the final
result rather than rewriting component modes.

**Duplicate is cheap in a vector model.** An `Instance` is a tool id, params, opacity, blend
and id ([edit.rs:51-59](../../crates/prism-core/src/edit.rs)). Duplicating a mask layer is
`clone + alloc_id`, but the app has no helper for it; a public `EditRecord::duplicate_instance`
or `duplicate_mask_layer` would avoid hand-copying ids and keep `next_id` consistent.

**Intersect is already there, but only as a layer operator.** Prism can intersect a new mask
with the accumulated mask (`Combine::Intersect`). It cannot intersect two existing sibling
layers without reordering, which is what Lightroom's "Intersect with Mask" and Capture One's
`Combine Masks > Intersect` do. In Prism, "intersect with layer B" is equivalent to moving B
after the current accumulator and setting `Intersect`; the UI can implement it that way, but
the layer list must allow reordering.

### 2.3 What to copy

- Keep both erase and subtract, with distinct icons and labels.
- Make layer order visible and draggable; show an Add/Subtract/Intersect badge per layer.
- Add per-layer invert before density, because it is the operation users expect when a
  component is "backwards" and it composes cleanly with the existing formulas.
- Add duplicate (and duplicate + invert) at the layer level; do not require the user to
  recreate a brush.
- Do not add more operators yet. darktable's seven operators are useful for compositing
  masks, but Prism's three cover the photographic workflow; extra operators multiply UI and
  test surface for little gain.

---

## 3. Range masks

### 3.1 Where the pixels come from

| Editor | Sampling point | Evidence |
| --- | --- | --- |
| Prism | The mask stack's **input frame**, before the ministack's entries. Edits below the mask stack change the selection; edits above it do not. | [exec.rs:1069-1082](../../crates/prism-core/src/exec.rs), test [pipeline.rs:317-356](../../crates/prism-tools/tests/pipeline.rs) |
| ART | The stage's `rgb` buffer passed to `generateMasks`; the delta-E reference is sampled from that same buffer. | [masks.cc:1069-1200](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1069-L1200), [masks.cc:1634-1676](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1634-L1676) |
| RawTherapee | `bufcolorig`, the local-adjustment stage buffer. | [iplocallab.cc:6554-6610](https://github.com/RawTherapee/RawTherapee/blob/ed85e6628fdc7a7ef305cb8c32c7075f70111abf/rtengine/iplocallab.cc#L6554-L6610) |
| darktable | The module's input buffer at that pipeline position; the parametric form carries its own blendif settings and colorspace. | [parametric.c:26-35](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/parametric.c#L26-L35), [parametric.c:190-260](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/parametric.c#L190-L260) |
| Lightroom | Adobe does not document the pipeline point. The mask is stored with the photo and range refinement is applied to the local adjustment. **[unverified]** | Official pages describe behavior, not internals. |
| Capture One | Luma Range is a dynamic mask combination on the layer; it can be re-edited after applying. The docs do not state whether global edits below the layer feed it. **[unverified]** | [Creating a Luma Range Mask](https://support.captureone.com/hc/en-us/articles/360002622857-Creating-a-Luma-Range-Mask), [Editing the Luma Range Mask](https://support.captureone.com/hc/en-us/articles/360002622897-Editing-the-Luma-Range-Mask) |

Prism's behavior is the same as ART's and RawTherapee's: a range mask is a **live selection at
its stack position**, not a snapshot of the original image. That is a feature (mask follows a
global exposure change below it) and a hazard (moving the mask stack changes the selection).
The UI should say "Range from image below this mask" or show the mask stack's position.

### 3.2 Color similarity

- **Prism:** one color, Oklab Euclidean distance with lightness weighted at 0.3:
  `d = length((ΔL * 0.3, Δa, Δb))`; tolerance maps to `r = tol / 100 * 0.3`; full selection
  inside `0.5r`, fade to zero at `r`. ([color/shader.wgsl:1-8](../../crates/prism-tools/tools/mask/color/shader.wgsl))
  This is a single-sample, isotropic similarity; no hue/chroma split, no edge awareness.
- **ART:** CIEDE2000 with separate L/C/H weights, plus a generalized-logistic decay around a
  range; the reference is the **median** of a small patch around the pick, not one pixel.
  ([masks.cc:654-707](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L654-L707),
  [masks.cc:1634-1676](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1634-L1676))
- **RawTherapee:** weighted Lab distance (chroma and hue split, lightness weight), then a
  threshold/decay ramp with configurable iteration and scope limits. It is not CIEDE2000.
  ([iplocallab.cc:6554-6610](https://github.com/RawTherapee/RawTherapee/blob/ed85e6628fdc7a7ef305cb8c32c7075f70111abf/rtengine/iplocallab.cc#L6554-L6610))
- **darktable:** a parametric mask is a set of channel ranges (blendif), not a single "color
  distance"; the user can shape L, C and H independently and boost/feather each. This is more
  powerful than a color picker and harder to put on a phone. ([parametric.c:190-260](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/parametric.c#L190-L260))
- **Lightroom:** "Color Range" samples a color or a dragged area and a **Refine** slider
  narrows/broadens it. The metric is undocumented. ([Lightroom Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))
- **Capture One:** the Color Editor's selection creates a raster mask; the docs describe the
  Color Editor's smoothness/range controls, not the distance formula. ([Creating a mask from a color range](https://support.captureone.com/hc/en-us/articles/360002633098-Creating-a-mask-from-a-color-range))

Prism's Oklab metric is modern and perceptually reasonable. The gap is the **single sample**
and the lack of a patch median: picking a noisy pixel gives a noisier selection than ART's
median-of-patch.

### 3.3 Several color samples

- **Lightroom Classic:** up to **five** samples; Shift-click adds, Option/Alt-click removes;
  the samples are part of one color range mask. ([masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))
- **Lightroom mobile:** one color per Color Range component; `Change Color` resamples; no
  documented multi-sample gesture on mobile. ([create masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/create-masks.html))
- **Capture One:** the Color Editor can hold multiple selections, but "when multiple selections
  are made using the Advanced option, only the highlighted selection is used for the mask";
  you can create a separate mask per selection. ([Creating a mask from a color range](https://support.captureone.com/hc/en-us/articles/360002633098-Creating-a-mask-from-a-color-range))
- **ART:** one reference per mask; a second color means a second mask, not a union of samples
  inside one mask.
- **Prism:** one `color` param. Multiple samples can be expressed today as multiple color
  layers with `Combine::Add`, since `add = max` is a union. That needs no schema change, but
  the UI must group them so the user sees one "Color range" component with several chips.

If Prism wants the samples inside one layer, the clean change is a `colors: List<Color>` param
(tool-level) and a shader that takes the max similarity over the list. That is a tool change,
not a core mask API change. A list also makes it possible to show chips and delete one sample.

### 3.4 Smoothing

- **Prism:** luminance uses a symmetric feather around `lo` and `hi` ([prelude.wgsl:321-324](../../crates/prism-core/src/wgsl/prelude.wgsl));
  color uses a fixed `smoothstep(0.5r, r, d)`. The only edge-aware-ish control is the
  `feather` mask modifier, which is a separable Gaussian blur applied **after** all layers
  are combined. ([feather/blur_h.wgsl](../../crates/prism-tools/tools/mask/feather/blur_h.wgsl))
- **ART:** a guided filter guided by the image's luminance, radius derived from the image size
  and detail parameter, plus an optional parametric blur. This is edge-aware and preserves boundaries better
  than a Gaussian on hair and foliage. ([masks.cc:1200-1400](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1200-L1400))
- **Capture One:** Luma Range has `Range`, `Falloff`, `Radius` and `Sensitivity`; Radius is a
  pixel width and Sensitivity adds edge/contrast detection, with 0 degenerating to a simple
  blur. ([Editing the Luma Range Mask](https://support.captureone.com/hc/en-us/articles/360002622897-Editing-the-Luma-Range-Mask))
- **Lightroom:** `Refine` for color range; `Show Luminance Mask` visualizes the range. The
  smoothing algorithm is undocumented. ([masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))

A Gaussian feather after combination is the wrong tool for a range mask: it softens the
composite boundary, not the range decision, and it cannot recover detail the range threshold
already cut. If Prism adds per-layer refinement, a small guided filter is the right primitive.
That needs a filter pass with the image as guide, not a pixel tool.

### 3.5 When the photo is edited afterwards

In Prism, the answer follows directly from the stack position:

- Edit **below** the mask stack: the range sees the edited pixels and the selection changes.
  This is verified by `luminance_range_mask_follows_the_image_below_it`.
- Edit **above** the mask stack: the range does not change; the local adjustment result is
  simply composited.
- Edit **inside** the ministack (the entries the mask applies to): the range does not change;
  it is computed from the input before those entries run. This avoids feedback loops.
- Move the mask stack: the range is recomputed against the new input, so the selection can
  change dramatically. This is the behavior ART/RawTherapee share, but users coming from
  Lightroom may not expect it.

`freeze_mask` trades re-editability for stability: it bakes the current mask at full
resolution and replaces the layer list with a bitmap, so later edits below no longer change
it ([engine.rs](../../crates/prism-core/src/engine.rs)). Preview/export consistency does not
need it: range masks already read a cached analysis buffer keyed by the stack-below content
(see 6.2), stable during a drag above and recomputed when the pixels below change.

---

## 4. Gradients and on-canvas handles

### 4.1 What editors expose

| Editor | Linear | Radial | Feather / rotation / resize |
| --- | --- | --- | --- |
| Lightroom mobile | Blue center pin; drag the outer white line to rotate; drag it outward/inward to expand or contract | White pins adjust the oval's size and shape; Feather slider | Rotation is the outer line; feather is a slider; `Show always` keeps the tool overlay visible ([create masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/create-masks.html)) |
| Lightroom Classic | Drag the gradient; overlay and color controls | Drag the oval; Feather slider | No documented handle list; the panel has Feather ([masking](https://helpx.adobe.com/lightroom-classic/help/masking.html)) |
| Capture One | Start/end lines; drag them to change coverage; drag the center line to rotate; Alt drags one side independently; Shift locks 45° | Lines and control handles; Shift draws a circle; Alt draws from a corner | Invert keeps the gradient editable; brushing or `Refine Mask` asks to rasterize ([Editing the Linear Gradient Mask](https://support.captureone.com/hc/en-us/articles/360002626538-Editing-the-Linear-Gradient-Mask), [Creating a Radial Gradient Mask](https://support.captureone.com/hc/en-us/articles/360002619037-Creating-a-Radial-Gradient-Mask)) |
| ART | Rectangle/polygon/gradient geometry with separate handles for top/bottom/left/right, rotation W/H, center, and two feather lines; scroll adjusts feather/size | Same handle system; rectangle roundness is a handle | Handles are explicit in `AreaMask`: `top_id_`, `bottom_id_`, `left_id_`, `right_id_`, `rotate_w_id_`, `rotate_h_id_`, `center_id_`, `feather_line1_id_`, `feather_line2_id_` ([areamask.h:70-112](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/gui/areamask.h#L70-L112)) |
| darktable | Anchor line; drag to move/rotate; scroll adjusts compression and curvature | N/A (ellipse/circle are separate shapes) | `compression` controls the gradient transition; `curvature` bends it; scroll gestures are handled in `_gradient_events_mouse_scrolled` ([gradient.c:110-190](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/gradient.c#L110-L190)) |
| Prism | `start`, `end` points; shader fades from start to end with no separate feather band ([linear/shader.wgsl](../../crates/prism-tools/tools/mask/linear/shader.wgsl)) | `center`, `radius_x`, `radius_y`, `angle`, `feather` ([radial/shader.wgsl](../../crates/prism-tools/tools/mask/radial/shader.wgsl)) | Handles callback exposes a Line at `start` and a Point at `end`; radial exposes one `Ellipse` at `center`; only point-valued params (linear endpoints, radial center) are draggable in the app |

### 4.2 Prism's actual handle support

The core already has the right abstraction: `Handle { id, shape, at }` with `Point`, `Line`,
`Circle`, `Ellipse`, `Rect`, `Path`, and `Engine::handles` maps a tool's handles through every
later geometry node to the final output frame ([tool.rs:193-208](../../crates/prism-core/src/tool.rs),
[engine.rs:2189-2225](../../crates/prism-core/src/engine.rs)). The Android overlay, however,
does not use it for masks. `on_canvas` builds targets only from `Point` and `Rect` params,
and `TargetKind` has only those two variants ([widgets.rs:2930-3006](../../crates/prism-android/src/widgets.rs)).
So today:

- Linear: `start` and `end` are Points, so both can be dragged; the `Line` shape is not drawn,
  and there is no rotation handle beyond dragging an endpoint.
- Radial: `center` is a Point and can be dragged; `radius_x`, `radius_y`, `angle` and `feather`
  have no handles at all. The `Ellipse` shape is ignored.
- The overlay's hit radius is 24 dp and the visual radius is 9 dp, both in screen space, and
  the visual layer is inside the zoom transform while input is unscaled
  ([widgets.rs:31-32](../../crates/prism-android/src/widgets.rs), [widgets.rs:3008-3025](../../crates/prism-android/src/widgets.rs)).
  That is exactly the right pattern for a phone: handles stay the same physical size at any
  zoom, and hit-testing uses the unscaled stage.

### 4.3 Keeping handles usable when zoomed on a phone

- **Screen-space size, not image-space size.** 24 dp hit radius is a good floor; 9 dp visual
  radius is visible without covering the subject. Do not scale either with zoom.
- **Separate move, resize, rotate and feather handles.** A single center point plus sliders is
  usable but slow. Lightroom's linear gradient uses the outer line as both rotation and
  expansion gesture; Capture One adds Alt for independent sides. Prism can expose:
  - linear: two endpoint handles, a rotation handle on the line, and (if a feather band is
    added) two feather handles;
  - radial: center, +X radius, +Y radius, rotation ring, feather ring.
- **Snap and constrain.** Shift/45° snap for rotation; aspect-lock for radial; clamp handles
  to the image bounds so they do not disappear under the panel.
- **Do not fight the photo gesture.** One finger on a handle drags it; one finger on empty
  image pans; two fingers pinch/zoom. This is a mode decision, not a core change.
- **Zoom loupe for fine placement.** A small magnified inset above the finger is the standard
  way to place a handle without covering it; Prism has no loupe yet. **[unverified]** as a
  requirement, but it follows from the 24 dp finger size.
- **Double-tap resets a handle**; the app already treats double-tap on a canvas handle as
  reset ([widgets.rs:3116-3126](../../crates/prism-android/src/widgets.rs)).

For linear, Prism's current gradient has no independent feather: the whole start→end interval
is the transition. Lightroom's linear gradient has a separate feather band (the outer line
expands/contracts the effect while the inner line stays put). If Prism wants that, add a
`feather` param to the linear tool and change the shader to
`1 - smoothstep(1 - feather, 1, t)`; that is a tool-level change, not a core mask API change.

---

## 5. Mobile UI: what Lightroom Mobile actually documents

Adobe's mobile help is explicit about the mask model but not about literal bar placement.
The following is what the official pages verify.

### 5.1 Creating a mask

1. Open a photo in Detail view.
2. Tap **Masking**.
3. Tap **Create new Mask**.
4. Choose **Select Subject**, **Select Sky**, **Select Background**, **Brush**,
   **Linear Gradient**, **Radial Gradient**, **Color Range**, or **Luminance Range**.
   (The desktop/cloud page also lists Select Objects, Select People, Select Landscape and
   Depth Range; the mobile pages I read list the subset above.)
5. The first mask is named `Mask 1`; rename via the three-dot menu. ([create masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/create-masks.html))

### 5.2 The component list and Add/Subtract

- A mask group appears in the **Masks** panel. Expand it to see its components.
- **Add to** opens a tool picker and adds a component in Add mode; **Subtract from** does the
  same in Subtract mode. ([manage masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/manage-masks-in-lightroom.html))
- Each component's **More** menu has Rename, Duplicate, Hide, Delete.
- Long-press the group for **Invert Mask** and **Duplicate & Invert Mask**.
- A component's **Mask options** panel has an **Invert** icon; sliding the panel out reveals
  component options. ([manage masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/manage-masks-in-lightroom.html))
- Adobe's group invert is the special first-component-invert + toggle-Add/Subtract behavior
  described in §2.1. It is a component-level convention that keeps components editable; it is
  not a plain `1 - mask`.

Lightroom Classic adds drag-and-drop of a tool selection within a group, to another group, or
out to create a new mask; Option/Ctrl-drag copies the selection. Its three-dot menu has
`Invert Mask`, `Duplicate and Invert Mask`, `Intersect Mask with`, `Duplicate`, `Hide`,
`Delete`, `Delete Empty Masks`, `Update AI Masks`, and `Auto Hide Masking Panel`.
([Lightroom Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))

### 5.3 Overlay display

From the mobile **Options** icon:

- **MASK OVERLAY**
  - `Show always` toggle.
  - `Mode`: Color Overlay, Color Overlay on B&W, Image on B&W, Image on Black, Image on White,
    White on Black.
  - `Color`: overlay color picker.
  - `Opacity`: overlay transparency.
- **TOOL OVERLAY**
  - `Show always`: keep the tool handles/overlay visible while editing.

([manage masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/manage-masks-in-lightroom.html))

The desktop page says the default selected-area overlay is **red**
([Lightroom desktop masking](https://helpx.adobe.com/lightroom-cc/using/masking.html)).
Classic exposes `Show Overlay`, a color picker, the same mode list, and `Auto Hide Masking
Panel`. ([Lightroom Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))

The `Show always` toggles suggest that the default is auto-hide: the overlay/tool chrome is
shown while editing and hidden otherwise. Adobe does not state the exact timer or whether
the overlay hides during a brush stroke. **[unverified]**.

### 5.4 Brush controls

- Mobile brush: **Size**, **Feather**, **Flow**; **Eraser** to remove; zoom in for detail;
  lower Flow for gradual masking. The mobile page does **not** list Density.
  ([create masks](https://helpx.adobe.com/lightroom/mobile/masks-and-selective-adjustments/create-masks.html))
- Classic/desktop brush: **Size**, **Feather**, **Flow**, **Density**, and **Auto Mask** to
  confine strokes to similar color. ([Lightroom Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html))

This is a useful product distinction: the desktop brush has both Flow and Density; the mobile
brush page exposes Flow only. Prism's brush has Flow and a layer density, but no per-stroke
Density cap. Do not label the layer density "Density" in the brush panel; it behaves
differently.

### 5.5 Top and bottom bars

Adobe's mobile pages describe the **Masking panel**, the **Masks panel**, the **Options**
dialog, and the tool panels, but not the literal top/bottom bar contents. A claim such as
"the top bar shows X and the bottom bar shows Y" is **[unverified]** from these sources; I did
not inspect a running Lightroom Mobile build or official screenshots.

A reconstruction consistent with the documented controls (not a citation): the top bar holds
the editor's back/**Done** and the mask-overlay visibility; the bottom area holds the **Masks**
component list with **Add to** / **Subtract from**, followed by the active tool's controls
(Size/Feather/Flow, or Feather, or Pointer/Rectangle + Refine). Treat the placement as a
design choice; the control set is what the docs verify.

What the docs do support as the mask-mode chrome:

- a way back / **Done** to commit the mask;
- the **Masks** list (groups + components) with Add to / Subtract from;
- the selected tool's controls (Size/Feather/Flow for Brush; Feather for Radial; Pointer/
  Rectangle + Refine for Color/Luminance Range);
- an **Options** entry for overlay mode, color, opacity and `Show always`.

For Prism, the existing app shell already has the right slots: a top header
([lib.rs:6762-6774](../../crates/prism-android/src/lib.rs)), a horizontal tool bar, and a
bottom panel with a scrollable parameter area. A mask mode can reuse them:

- **Top:** back/close, mask name, overlay eye, Done.
- **Bottom:** component strip (base + Add/Subtract badges, horizontal scroll), then the
  selected component's controls. While brushing, collapse the component strip to one row and
  keep Size/Feather/Flow/Erase above the safe area.
- **Add/Subtract:** a segmented control next to the component strip, not hidden in a menu.
- **Overlay:** reuse a red tint at ~50% over the rendered mask; `Show always` toggles the
  overlay, `Tool overlay` toggles handles. Hide the overlay on stroke start if `Show always`
  is off, restore it on stroke end.

### 5.6 One finger paints, two fingers navigate

The mobile docs say "paint over the area" and "zoom in for more precise brush work" but do
not spell out gesture arbitration. **[unverified]** Lightroom's exact gesture mapping. The
design that fits Prism's existing input model:

- When a brush mask is armed, one-finger drag emits `StrokeEvent` Begin/Move/End to the brush
  instance; two-finger pinch/pan keeps the existing photo zoom gesture.
- Stylus pressure maps to `StrokeEvent.pressure` (Prism already stores it and multiplies it
  into dab flow); tilt is available but unused.
- A short delay before the first dab avoids painting on a tap that was meant to dismiss chrome.
- Coalesce move events per frame; do not call `set_param` for every raw touch sample.

This needs no core API: `StrokeEvent`, `Phase`, `PointerKind` already exist
([tool.rs:210-231](../../crates/prism-core/src/tool.rs)), and the brush callback already
appends points ([prism-tools/src/lib.rs:1284-1307](../../crates/prism-tools/src/lib.rs)).

---

## 6. Coordinates: crop, geometry, preview vs export

### 6.1 The coordinate model

Prism positions are `Pt`, normalized to the original long edge, with the frame origin carried
in `PixelCtx`. `core_px_to_pos` adds the tile origin to the pixel coordinate and divides by
`scale * long_edge`;
`core_pos_to_px` is the inverse ([prelude.wgsl:47-48](../../crates/prism-core/src/wgsl/prelude.wgsl)).
Brush radius and gradient geometry are `Pt`, so they stay attached to image content at any
render scale. Feather radius is `source_pixels`, converted by `scale / source_bin`
([engine.rs:958-966](../../crates/prism-core/src/engine.rs)).

Consequences:

- A mask stack **below** a geometry entry sees the pre-geometry frame; its mask is carried
  through the crop/straighten resample with the image.
- A mask stack **above** geometry sees the post-geometry frame; the radial-after-geometry test
  confirms this ([geometry.rs:685-740](../../crates/prism-tools/tests/geometry.rs)).
- Moving a crop below a mask changes the pixels the mask is applied to, not the mask's
  coordinates. Moving a crop above a mask changes neither the mask nor its position relative
  to the source content; the mask is content-attached.

This is a sensible model, but it is not obvious to users. The app should show which side of
geometry a mask stack sits on, or simply always insert new mask stacks immediately above the
last geometry entry (Lightroom-style: mask in the displayed frame). That is a product
decision, not a core constraint.

ART does the same thing explicitly: `generateMasks` takes `offset_x`, `offset_y`,
`full_width`, `full_height` and `scale`, and normalizes dab coordinates to the full image
before applying the ROI offset ([masks.cc:1069-1082](https://github.com/artraweditor/ART/blob/86f4169aa2fe501b41731c4703b7b49b65e5d82f/src/engine/masks.cc#L1069-L1082)).
darktable transforms mask points through the pipe with `DT_DEV_TRANSFORM_DIR_BACK_INCL`
before rasterizing ([brush.c:3040-3057](https://github.com/darktable-org/darktable/blob/0217b5f1d5cf325ef68fbc29a9afe73fac4f09e2/src/develop/masks/brush.c#L3040-L3057)).
GIMP resizes/scales a layer mask with its layer ([gimplayer.c:1237-1295](https://github.com/GNOME/gimp/blob/5218e1c69006dfbb1ae5be40df6c6c8c44c0e750/app/core/gimplayer.c#L1237-L1295)).
Capture One warns that combined-mask positioning "may vary with significant changes to crop
or aspect ratio" ([Combine Masks](https://support.captureone.com/hc/en-us/articles/31021514753053-Combine-Masks)).

### 6.2 Preview vs export

- **Vector masks** (brush, gradients) re-rasterize at the render scale. Export at scale 1.0
  gives the full-resolution shape; preview at 1600 px gives the same shape sampled coarsely.
  This is the correct model: do not upscale a preview mask for export.
- **Range masks** were originally read at the render scale: preview saw the proxy and export
  saw full resolution, so a hard luminance/color threshold could select different pixels near
  edges and noise could flip pixels across it. Mask tools that declare `reads_image = true`
  in their `tool.toml` (color and luminance range) are now evaluated **once** from the
  stack-below image at a fixed 2048 px long edge of the stored source (capped at its size;
  the over-cap proxy for a proxied raw, never a binned quick develop), cached by the
  stack-below content and the layer's params. Every render (preview, binned preview, mask
  overlay, export) reads that one analysis. A render at or below the analysis scale samples
  it directly; a larger one lifts it with a guided filter whose guide is the layer's own
  continuous response at render scale (radius `max(6 source px, 2 analysis texels)`,
  eps 1e-3, halo `2r`), so the selection matches the preview while edges follow the
  full-resolution photo, including equal-luminance color edges. `freeze_mask` renders the
  same mask tiled at scale 1.0. The analysis resolution is fixed because the preview
  proxy's scale is chosen per request and does not exist for exports.
- **Feather** is a separable Gaussian in `blur_h/blur_v`, but the kernel caps at 64 samples:
  `r = min(ceil(sigma * 3), 64)` ([feather/blur_h.wgsl:1-15](../../crates/prism-tools/tools/mask/feather/blur_h.wgsl)).
  With `sigma = radius * 0.5`, any radius above ~43 px at the current render scale is
  truncated. Preview and export truncate at different physical radii, so a large feather can
  look different between the two. This is code-derived, not visually verified; it should be
  tested with a large-radius feather before shipping. **[unverified visually]**
- **Mask overlay** should render at screen resolution from the same mask evaluation, not from
  a separately cached preview mask, or the overlay will disagree with the final edit.

The external editors handle this by keeping the mask geometry resolution-independent and
re-rasterizing at the pipe's scale (darktable, ART), or by storing the mask at image
resolution (GIMP/Krita). None of them upsample a screen-resolution mask for export.

`freeze_mask` renders through the tiled `render_mask` path at scale 1.0 (without the
geometry above the stack), so a frozen mask is full-resolution and stable across
preview/export without needing a full-frame texture; the trade is that it no longer follows
edits below it
([engine.rs](../../crates/prism-core/src/engine.rs)).

---

## What could not be verified

- Lightroom/Lightroom Classic brush storage (vector vs raster), the exact Flow/Density
  accumulation rule, and the pipeline point at which range masks sample. Adobe documents
  behavior, not internals.
- The literal top/bottom bar contents in Lightroom Mobile mask mode. The official pages
  describe the Masking/Masks panels and Options dialog but do not document bar layout; no
  running build or official screenshot was inspected.
- Capture One's internal mask representation and brush stroke storage. Its docs verify that
  brush masks are pixel-based and gradients/Luma Range are dynamic until rasterized, not the
  data structures.
- darktable's brush "density" is a shape property with `max()` falloff, not a build-up brush;
  this is clear from code, but the user-facing intent of every density/hardness combination
  was not tested.
- Prism performance numbers. No profiling or cargo run was done (the checkout is shared with
  other agents). The `O(pixels × dabs)` claim is from reading the shader, not a measurement.
- The large-feather preview/export difference is derived from the 64-sample cap and the
  scale-dependent sigma; it was not rendered and compared.

---

## Recommendations for Prism

Each verdict is about the core engine. UI-only work is listed under the item; a tool-level
change is not an engine change unless it touches a `prism-core` type.

### 1. Brush: keep vectors, add incremental rasterization and one-stroke undo

**Verdict: needs an engine change** — internal to `Exec`/`eval_mask`; public API unchanged.
If pressure should also drive radius/hardness, that is a serialized `prism_core::params::Stroke`
change.

- Keep the vector stroke list as the source of truth and replay it at export resolution.
- Keep a persistent mask texture for the in-progress stroke; stamp only the new segment's
  dabs, scissor to a dirty rectangle, and start from the committed prefix. Do not loop all
  dabs per pixel.
- Render the drag at preview (or half) resolution and do one full-resolution pass on release.
- Add one undo record per stroke in the app; snapshot/truncate the stroke vector. Core has no
  history today.

### 2. Composition: add per-layer invert and duplicate; keep whole-mask invert simple

**Verdict: needs an engine change** — public API: `prism_core::edit::MaskLayer` (new
`invert: bool`; `FORMAT_VERSION` or a documented serde default) and an `EditRecord` duplicate
helper.

- Add `MaskLayer.invert`, applied before density/combine; keep `Mask.invert` as
  `1 - combined mask` after modifiers and before stack opacity.
- Add `EditRecord::duplicate_instance` / `duplicate_mask_layer` so ids and `next_id` stay
  consistent.
- Keep eraser and Subtract visually and semantically distinct: eraser is local to the brush
  layer, Subtract removes from everything accumulated before it.
- Disable Subtract/Intersect on the first layer in the UI (or define empty-seed semantics in
  the engine); today the first layer behaves like Add regardless of its mode.

### 3. Range masks: eyedropper, multiple samples, and a fixed analysis contract

**Verdict: needs an engine change** — only for per-layer range smoothing and a fixed analysis
resolution; public API: `MaskLayer` (pre-modifiers) and possibly `RenderRequest`. The
eyedropper and multi-sample path need no engine change.

- Use `Engine::probe(..., ProbePoint::Before(mask_stack_id), ...)` for the eyedropper so the
  sample is exactly what the range mask sees.
- Express multiple color samples as multiple color layers with `Combine::Add` (union), grouped
  in the UI; or add a `colors: List<Color>` param to the color tool (tool-level).
- Use a guided/edge-aware refinement per layer if range edges must be clean; the current
  `feather` modifier is a Gaussian after combine and softens the composite, not the range
  decision.
- To make preview and export select the same pixels at hard thresholds, evaluate the range
  from a fixed-resolution analysis buffer and sample it at render scale. Otherwise document
  that range masks are preview-scale-dependent.

### 4. Gradients: use the existing handle API; add a linear feather band

**Verdict: matches the current engine** — `Engine::handles` / `screen_to_tool` and
`HandleShape::Ellipse/Line` already exist. App work only; the optional linear feather is a
`prism-tools` parameter/shader change.

- Draw and hit-test ellipse/line handles for radial `radius_x`, `radius_y`, `angle`,
  `feather`, and linear endpoints/rotation. Keep the current 24 dp hit radius and 9 dp visual
  radius, unscaled by zoom.
- Add 45° snapping for rotation and double-tap reset (the app already resets canvas handles
  on double-tap).
- If Lightroom-style linear feather is wanted, add a `feather` param to
  `builtin.mask.linear` and use `1 - smoothstep(1 - feather, 1, t)`; today the whole
  start→end interval is the transition.

### 5. Mobile UI: a dedicated mask mode, with one public engine addition

**Verdict: needs an engine change** — public API: `Engine::render_mask` (or a texture-into
variant) for overlay and thumbnails. Component list, Add/Subtract, brush controls and gesture
routing are app work.

- Add a **Masks** entry / `+ Mask` action that creates a `MaskStack`; mask tools cannot be
  added through the normal `addable` path because they output `Mask`.
- Top bar: back/close, mask name, overlay eye, Done. Bottom: component strip with
  Add/Subtract badges, then the selected component's controls. Keep brush Size/Feather/Flow/
  Erase reachable while painting.
- Overlay: red default, opacity, `Show always`, tool overlay `Show always`; auto-hide chrome
  while brushing and restore on lift.
- One finger paints when the brush is armed; two fingers pinch/pan. Emit `StrokeEvent` and
  coalesce moves; `StrokeEvent`, `PointerKind` and the brush callback already exist.
- Do not label layer density "Density" beside Flow; Prism has no per-stroke density cap.
  Call it "Layer strength" or add a real brush density (a `Stroke`/shader change).

### 6. Coordinates: keep PT, fix the scale-dependent parts, test both sides of geometry

**Verdict: needs an engine change** — internal feather shader and range analysis (possibly
`RenderRequest`); the PT coordinate model itself matches and should not change.

- Keep PT for brush/gradient geometry and keep `Engine::handles` mapping through geometry.
- Decide and document where a new mask stack sits relative to the last geometry entry; above
  geometry matches the displayed frame, below geometry is the content-survives-crop option.
- Remove the 64-sample cap in the feather blur (or downsample large-radius blurs before the
  separable pass) so preview and export use the same kernel; test 200 source px at two render
  scales.
- Range masks now evaluate at a fixed analysis resolution (implemented, see 6.2);
  `freeze_mask` is only needed to stop a mask following edits below it.
