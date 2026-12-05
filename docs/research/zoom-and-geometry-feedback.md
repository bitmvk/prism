# Research A: zoom in crop view, and instant geometry/slider feedback

2026-12-06. Read-only research. This note extends
`docs/research/fast-preview-rendering.md` (T1–T12) and does not repeat it. Claims tagged
**[src]** were read in source code at the commit given below. **[doc]** means read in official
docs or a patent. **[unverified]** means not confirmed from a primary source.

Sources cloned (shallow) and read:

| Project | Commit | Date |
| --- | --- | --- |
| darktable | `71da58bafcb96a4309f6d40055c706daf8af0560` | 2026-12-05 |
| vkdt | `8397aaa4c92a9a84d287862f899eec840be7f558` | 2026-12-05 |
| RawTherapee | `ed85e6628fdc7a7ef305cb8c32c7075f70111abf` | 2026-11-29 |

Line numbers below refer to these commits. GitHub links use the form
`https://github.com/<repo>/blob/<sha>/<path>#L<n>`.

---

## 0. Where Prism is today (it has moved past the earlier note)

The earlier note's gaps #1 and #5 ("one preview scale", "no progressive rendering") are
already closed in `crates/prism-editor/src/render.rs`. That file has `Quality::{Quick,
Interactive, Final}`, `INTERACTIVE_LONG_EDGE = 800`, `QUICK_LONG_EDGE = 400`, a settle timer,
and a tiled zoom pyramid (`tiles.rs`: "discrete power-of-two levels, fixed integer tile grid
per level … LRU byte-budget cache, prioritized background tile worker").

The crop view (`stage.rs:746`, `CropView::Crop`) renders "every transform, no crop" through
the real pipeline (`prism_tools::geometry_uncropped`). `crop_frame.rs` zooms the view so the
box fills the stage, and shows coarser pyramid tiles while a gesture runs.

The problems the owner reports therefore don't come from missing proxies. They are about
**how stale pixels are placed on screen when geometry or zoom changes**. That is the main
subject of this note.

---

## 1. Findings per editor

### 1.1 darktable [src]: every buffer remembers where it came from, and stale buffers are re-placed

This is the most relevant finding for problem 1.

**a. Each rendered frame carries its geometry in *source* coordinates.**
`dt_frame_geometry_t` stores the frame's size and scale. It also stores "its center and two
points beside it taken back to the input image, which carry rotation"
(`src/develop/frame.h:40–47`).

**b. Paint time re-projects stale frames through the *current* geometry.**
`dt_view_paint_surface` (`src/views/view.c:1881`) works in four steps:

1. It takes the frame's stored source-space points, the preview's stored points and the
   viewport centre.
2. It runs them forward through the current geometry modules:
   `dt_dev_distort_transform_plus(dev, port->pipe, 0, DT_DEV_TRANSFORM_DIR_ALL_GEOMETRY, pts, 7)`
   (`view.c:1911`).
3. It builds a Cairo similarity transform from the three mapped points: rotation, scale and
   translation (`_match_rotation`, `view.c:1852`, applied at `view.c:2108` and `view.c:2140`).
4. It paints the old buffer under that transform.

So if the user changes rotation or perspective, or zooms, the last buffer is drawn rotated,
scaled and moved to where its content now belongs until a fresh one arrives. The view never
jumps and never shows wrong-place content. It shows right-place content that is a bit stale.

**c. A low-res whole-image layer always sits underneath.**
The preview pipe renders the whole image at low resolution. It is painted first as a
fallback, under the same re-projection, whenever either of these holds:

- the main buffer's scale differs from the current zoom by more than 9%
  (`fabsf(backbuf_scale / buf_scale - 1.0f) > .09f`), or
- the main buffer doesn't cover the viewport (`view.c:2083–2091`).

The detailed buffer is then painted over it. Painting the fallback also marks the full pipe
`DT_DEV_PIPE_ZOOMED`/`DIRTY`, which is what triggers the fresh render (`view.c:2093–2097`).
Rendering is *driven by the compositor noticing a coverage or scale gap*, not by the gesture
handler.

**d. The viewport is anchored in input-image coordinates.**
`develop.c:~880` (comment in `dt_dev_process_image`'s zoom restore) says "port->zoom_x/zoom_y are in input pixel coordinates". This is why
a geometry change doesn't move what the user is looking at. The anchor lives *before*
geometry, and the output-space centre is recomputed through the current geometry.

**e. Over-render around the viewport.**
After a pan or zoom, the full pipe renders `anticipate_move` × viewport size. The default is
1.2 ("expand the calculated area after a move … to try to avoid immediate need to
recalculate", `data/darktableconfig.xml.in:4487–4491`; used at `develop.c:832, 921`).

**f. Cancellation mid-pipeline.**
`_dev_pixelpipe_early_exit` (`pixelpipe_hb.c:2309`) aborts a pipe run between modules in
three cases:

- the parameters changed (`pipe->changed != UNCHANGED`),
- the zoom changed (`DT_DEV_PIPE_ZOOMED`), or
- the GUI is leaving.

Stale work stops at the next module boundary. It is not allowed to finish.

**g. Crop while focused: the image is uncropped, the box is GUI state, commit on focus-out.**
- `crop.c:628`: `commit_params` sets `cx=cy=0, cw=ch=1` when `dt_iop_has_focus(self) &&
  dt_pipe_is_basic(pipe)`. The screen pipes (FULL|PREVIEW, `pixelpipe.h:59`) render
  uncropped, and export does not.
- The box is `g->clip_x/y/w/h`, in output (post-all-geometry) coordinates.
- `_commit_box` (`crop.c:323`) maps the box back to crop-module coordinates with
  `dt_dev_distort_backtransform_plus(..., DT_DEV_TRANSFORM_DIR_FORW_EXCL, ...)`. It writes
  params only on focus-out or explicit commit (`gui_focus`, `crop.c:673–712`).
- `_set_max_clip` (`crop.c:410`) pushes the image corners forward through the pipe's
  geometry to get the legal crop area. It caches the result per preview-pipe hash, so it is
  recomputed only when the preview changes.
- Crop sits *after* ashift (rotate/perspective) in the pipe (see i), so the overlay always
  works in the rotated frame.

**h. "Fast pipe" while a geometry module is focused.**
crop, ashift and clipping declare `IOP_FLAGS_ALLOW_FAST_PIPE` (`crop.c:147`, `ashift.c:134`,
`clipping.c:368`). While such a module is the GUI module, screen pipes get
`DT_DEV_PIXELPIPE_FAST` (`pixelpipe_hb.c:2343–2352`). Expensive modules then take cheaper
paths:

- demosaic and cacorrect: `run_fast`
- diffuse, grain, dither, colorequal: `fastmode`
- filmicrgb: no highlight reconstruction
- denoiseprofile: skipped work

(grep `dt_pipe_is_fast` in `src/iop/`.) In other words, **interaction quality is chosen by
the tool being edited**, not by a global switch.

**i. Cache priority for the edited module.**
`pixelpipe_hb.c:2711–2730`: the input cacheline of the focused module is marked "important"
in the pixelpipe cache (it is copied back from GPU even when that's expensive). So is the
input of the last-history module and of modules flagged `IOP_FLAGS_WRITE_PIPECACHE_IN`. Each
slider tick then re-runs only the focused module and those after it.

**j. Pipeline order (v5.0, `common/iop_order.c:306+`):**

| Order | Modules |
| --- | --- |
| 1 | rawprepare |
| 8 | demosaic |
| 11–17 | rotatepixels, scalepixels, **lens**, **ashift** (rotate + perspective), **flip**, clipping |
| 18–20 | liquify, spots, retouch |
| 21 | exposure |
| 24 | toneequal |
| 24.5 | **crop**: "should go after all modules that may need a wider roi_in" |
| 28.5 | diffuse, blurs |
| 35 | sharpen |
| 41.5–46 | colorbalancergb, filmic, sigmoid |
| 65 | **grain** |
| 68 | **vignette** |
| 69.4 | finalscale |

Geometry goes early, right after demosaic. Crop is late enough to give neighbourhood filters
their context. Vignette and grain come after crop, so they follow the *cropped* frame.
Drawn masks are defined in input coordinates and pushed through `distort_transform`, so local
adjustments stick to image content across geometry changes.

### 1.2 vkdt [src] (Vulkan, all GPU; the closest analog to Prism)

**a. Zoom and pan are pure display transforms.**
`dt_image_zoom` / `dt_image_zoom_at` (`src/gui/widget_image_util.h:50–110`) only change
`look_at_x/y` and `scale` on the image widget. They set no graph run flags. The displayed
texture is the pipeline's `display:main` output. At the finest LOD the display sink has
`max_wd = max_ht = 0` (`render_darkroom.h:31–33`), which appears to mean "unbounded", i.e.
the full processed resolution, so zooming in shows real pixels without a re-render
[inferred from code; not stated in docs].

**b. Interaction LOD.**
`dt_gui_set_lod(lod)` (`render_darkroom.h:17–37`) sets the display sink to
`center_wd/(lod-1)` and reruns the whole graph (`s_graph_run_all`).

- It switches to `lod_interact` on `interact_begin`, mouse-wheel scrolling (`scroll_busy`),
  dragging on a module's display and brush strokes.
- It switches back to `lod_fine` on `interact_end` or `widget_end()`
  (`render_darkroom.c:428–442`, `render_darkroom.h:2050–2057`).
- The default `lod_interact` is **2 on Qualcomm GPUs, 1 elsewhere** ("hacky fix for more fun
  on adreno phones", `render_darkroom.c:1284`). The author found that Adreno phones need a
  reduced-resolution interaction pipe even with an all-GPU pipeline.

**c. Crop and perspective editing show the uncropped, undistorted image.**
- On "crop start" (`render_darkroom.h:~1123–1165`) it copies the crop param into
  `wstate.state`, writes the default `(0,1,0,1)` into the module, and reruns.
- The box is drawn by the GUI (`widget_image.h:103–167`, `nk_stroke_polygon` through
  `dt_image_to_view`).
- The param is written back on "done".
- The perspective-quad widget (`render_darkroom.h:990–1017`) also saves and zeroes `rotate`
  and resets the quad, "so the image will not appear distorted". Escape restores them
  (`render_darkroom.c:219–223`).

**d. ROI with a context buffer.**
The pipe design note says: "if the roi is not full, it will come with a context buffer
(preview pipe)" (`src/pipe/readme.md:35–38`). This is the same idea as darktable's preview
underlay, but inside the graph.

**e. Geometry in the pipe.**
The `crop` module does crop, rotate and perspective in one node (`src/pipe/modules/crop/`).
There is no display-time warp: a rotate-slider change reruns the graph at the interaction
LOD.

### 1.3 RawTherapee [src] (ART is a RawTherapee fork; same structure [unverified for ART])

**a. A rough whole-image fallback while the detailed crop is missing.**
On zoom or position change, if the high-quality data isn't computed yet,
`CropHandler::setZoom` clears `cropPixbuf` and starts `M_HIGHQUAL` (`rtgui/crophandler.cc:196–203`).
Until the detail arrives, `CropWindow::expose` paints
`PreviewHandler::getRoughImage(cropPos, size, zoom)`. That is the low-res *whole-image*
preview, scaled with `INTERP_NEAREST` to the current zoom and position
(`rtgui/cropwindow.cc:2082–2125`, `rtgui/previewhandler.cc:172–203`). The crop overlay is
drawn on top of either image.

**b. Crop never reprocesses.**
In `rtengine/refreshmap.h`, the crop event is `CROP = M_CROP` only. The editor shows the full
image with the crop as an overlay (`drawCrop(…, useBgColor, …)`). A `TRANSFORM` event re-runs
from `M_TRANSFORM` down and skips raw and demosaic (`refreshmap.h:69`).

**c. Quality tier inside the geometry op.**
`ImProcFunctions::transform` uses `highQuality = false` (bilinear) when `scale != 1`, i.e.
for the downscaled preview. It uses cubic, with optional CA correction and the log method,
at 1:1 and for export (`rtengine/iptransform.cc:674–685, 1300–1315`).

**d. Detail windows are sub-sampled crops.**
`Crop::update` renders at a `skip` sub-sampling factor (`rtengine/dcrop.cc:63, 170–246`).

**e. The straighten tool is a pure overlay.**
While dragging, only a guide line is drawn (`drawStraightenGuide`, `cropwindow.cc:2134`). The
rotation is applied on release.

### 1.4 GIMP [doc]

The transform tools draw an on-canvas preview of the transformed layer. GIMP 3 manual:
"Composited preview … renders the preview of the transformed layer exactly where it is in the
layers stack, with the opacity and blending mode". Without it, the preview is drawn above
everything.

"Synchronous preview" (experimental) renders it synchronously. The commit message says this
"reduces the lag for painting the preview, but can harm responsiveness for bigger images,
where rendering the preview is slow". Sources:
[docs.gimp.org/3.0 transform tools](https://docs.gimp.org/3.0/en/gimp-tools-transform.html),
[commit, Jan 2020](https://lists.gnome.org/archives/commits-list/2020-January/msg07607.html).

So the default is a cheap preview: a warp of the layer drawn on its own. The accurate
composited render is opt-in. That the default preview is a matrix warp of the layer's pixels
at display time is **[unverified]** at source level.

GEGL has mipmap rendering ("at 50% zoom we only need to deal with quarter of the pixel
count"), but in 2015 it was not on by default. Its current use in the GIMP canvas is
**[unverified]** ([librearts 2015](https://librearts.org/2015/06/gegl-gets-mipmaps/)).

### 1.5 Krita [doc]

Instant Preview, formerly "Level Of Detail/LOD strokes", "works by taking a smaller version
of the canvas" to show feedback "while Krita calculates the real stroke in the background".
It needs OpenGL 3. It applies to the freehand brush, geometric tools, **Move Tool, Filters**
and animation. Some brush settings "will give a feeling of 'popping' when the stroke is
finished" ([docs.krita.org Instant Preview](https://docs.krita.org/en/reference_manual/instant_preview.html)).
Krita's documented downside is the visible pop on swap when proxy and final differ in more
than sharpness.

### 1.6 Adobe [doc: patent; product behaviour unverified]

US 8,885,208, "Progressive refinement of an edited image using secondary high resolution
image processing". Adobe, filed 2006, granted 2014 ([Google Patents](https://patents.google.com/patent/US8885208)):

- A low-resolution proxy result (can be on the GPU) is displayed "before completion of the
  determining at the second processor".
- The high-res result is tiled, and "the updated tile is reduced in size so that it can be
  used to update a lower resolution version". In other words, finished full-res tiles are
  **downsampled into the displayed proxy, tile by tile**, so there is no single swap.
- "a transition between resolution levels can be done without decimating the higher
  resolution tiles".
- "updating the display is deferred until a predetermined elapsed time or area threshold has
  been exceeded". Small refinements are batched to avoid flicker.

The patent covers the pattern. It does not prove Lightroom ships it.

Lightroom's reported behaviour (softer or pixelated image while a slider is held, sharp on
release) comes from user forum threads. An Adobe employee in a 2012 Lightroom 4.3 thread
attributed it to "an optimization we added in 4.3 to keep rendering speed up while moving the
sliders". That came from a search summary; I did not fetch the thread → **[unverified]**.

The Lightroom GPU FAQ (helpx) returned 403 and could not be read. How Lightroom geometry
(Transform panel, crop angle) is rendered while dragging is **[unverified]**.

### 1.7 Apple [doc]

- **Photo editing extensions** are told to edit against `displaySizeImage` and touch
  `fullSizeImageURL` only when the user finishes
  ([startContentEditing](https://developer.apple.com/documentation/photosui/phcontenteditingcontroller/startcontentediting(with:placeholderimage:))).
  Apple's platform guidance is proxy-while-editing, full-res once at commit.
- **Core Image** pulls by ROI. Each kernel's ROI callback maps a destination rect to the
  source rect it needs, and `CIImageProcessorKernel.roiTileArray` can request tiles
  ([CIKernelROICallback](https://developer.apple.com/documentation/coreimage/cikernelroicallback)).
  This is the same backward pass Prism's engine has.
- How Apple Photos renders crop and straighten live is **[unverified]**.

### 1.8 No primary source found

All of the following are **[unverified]**:

- Snapseed, Google Photos and Lightroom Mobile internals.
- Capture One, VSCO, Photopea, Pixelmator/Photomator, filmulator, PhotoFlow and
  digiKam/showFoto. digiKam's editor is CPU (DImg) with a preview-sized image. Its transform
  tools render a preview widget on a downscaled copy.

Observable behaviour shared by Snapseed, Google Photos, Apple Photos and Lightroom Mobile:
straightening rotates the photo smoothly under a fixed crop frame with a grid, with no
visible loss in sharpness during the drag.

That smoothness at full sharpness is consistent with a **display-time warp of a cached
texture**. It is less consistent with a per-tick pipeline re-render. This is inference from
observation, not a source.

---

## 2. Answers to the brief's questions (cross-editor synthesis)

**View vs edit render.**
Every editor with source available keeps the on-screen placement separate from the render:

- vkdt: zoom/pan never re-renders.
- darktable: re-projects old buffers and lets the compositor's coverage check request new
  ones.
- RawTherapee: shows the rough whole-image preview scaled to the current zoom until detail
  arrives.

No editor I could read blanks the view or waits for the render before moving it.

**Stale vs fresh without a jump.**
The working recipe (darktable) has three parts:

1. Store the render geometry with each buffer *in pre-geometry source coordinates*.
2. At paint, forward-map it through the *current* params and draw under that transform.
3. Always underlay a coarse whole-image layer under the same transform.

The underlay matters because fresh tiles never leave holes, and stale tiles are never in the
wrong place, only stale in content. The Adobe patent adds downsampling finished full-res
tiles into the proxy, deferred by a time or area threshold.

**Crop/transform mode.**
All three open-source editors show the image *uncropped* with a GUI-owned box, and commit the
box to params only on done or focus-out (darktable `crop.c`, vkdt `render_darkroom.h`,
RawTherapee overlay).

For rotation and perspective *while dragging*:

- darktable re-runs the (fast-flagged) pipe and re-projects the previous buffer meanwhile.
- vkdt re-runs at the interaction LOD.
- RawTherapee's straighten tool is an overlay line until release.

None of the open-source editors warps a cached pre-geometry texture on the GPU as the
*primary* feedback. darktable's paint-time similarity transform is a partial form of it,
limited to rotation, scale and translation, and applied to the stale frame only.

**Pipeline position of geometry.**
In darktable, lens, rotate/perspective and flip come right after demosaic, before tone and
local edits. Crop comes after neighbourhood filters. Vignette and grain come after crop.
RawTherapee's transform step also sits early and includes the vignetting and gradient
multipliers inside the transform loop (`iptransform.cc:1297`).

**Ordinary sliders.**
- Proxy resolution while dragging: vkdt `lod_interact`, Krita LOD, RawTherapee `skip`,
  Adobe patent.
- Module-specific fast paths: darktable `DT_DEV_PIXELPIPE_FAST`, RawTherapee bilinear
  transform at scale ≠ 1.
- Cached input of the edited module: darktable "important" cacheline.
- Cancellation at module boundaries: darktable `early_exit`.
- Avoiding a visible jump: (i) keep the last good frame on screen and draw it under the
  current transform; (ii) Adobe progressively merges refined tiles with a time/area deferral.
- Krita documents that the pop is visible when the proxy is *semantically* different (e.g.
  spacing), not when it is only softer.

---

## 3. Architectures for a wgpu mobile editor

### A. Re-render the pipeline at a proxy resolution on every tick, final on release
(vkdt `lod_interact`, Krita, Adobe patent; Prism today.)

- **Pros:** Always semantically correct (masks, vignette and grain all right). One code path.
- **Cons:** Latency is pipeline time at the proxy size, and on Adreno-class GPUs that is
  still more than one frame for heavy stacks. Overlays drawn by the UI at 60 fps run ahead of
  the image, which is exactly the "guides move faster than the photo" symptom. On release,
  the swap to sharp is visible if the proxy differs.

### B. Display-time geometry warp of a cached pre-geometry texture (GPU quad/mesh) while a geometry control is active
(Partial evidence: darktable `_match_rotation` re-projection; GIMP's non-composited transform
preview; observed behaviour of Photos-style straighten [unverified].)

How it works:

1. On entering crop/geometry, render once the image *before* the geometry tool(s), uncropped.
   Or, cheaper: render the current uncropped output, and warp by the *delta* between the
   params it was rendered with and the current params.
2. While dragging, the compositor draws that texture through the geometry's forward map:
   - a 3×3 homography for rotate, offset, scale and perspective;
   - a tessellated mesh for lens distortion.
3. The guides and crop box use the same matrix, so they move in lockstep with the image by
   construction.
4. On release (or settle), run a real Final render and keep drawing the warped texture until
   it lands.

- **Pros:**
  - Zero pipeline work per tick, one textured draw per frame, true 60/120 fps on phones.
  - Sharp during the drag.
  - Guides can't drift from the image because both share one transform.
  - Fits wgpu naturally: a vertex shader with a uniform matrix.
- **Cons:**
  - Exact only when everything *after* the geometry is geometry-invariant (pointwise tone and
    colour). Things defined in output space look wrong until release: post-crop vignette and
    grain, and masks placed after geometry.
  - Needs the warped texture to cover the area the new params reveal. For an uncropped crop
    view, rotate/perspective expose blank corners anyway, which is fine.
  - The renderer must expose the tool's forward map as a matrix or mesh on the app side.
    Prism tools already expose `bounds`/`handles` callbacks and an inverse map for ROI, so
    the forward map is a natural addition.

### C. Geometry-tagged buffers + coarse underlay compositor (darktable model) for zoom/pan and for every stale frame

How it works:

1. Every texture the compositor holds (fit preview, pyramid tiles, interaction frames) is
   tagged with `(edit_rev, params of geometry tools, anchor points in source coordinates,
   scale)`.
2. Each frame, the compositor draws:
   - (i) the coarse whole-image layer, then
   - (ii) whatever tiles exist for the target level, then
   - (iii) fresher levels.
   Each layer goes under the transform obtained by forward-mapping its anchors through the
   *current* params.
3. The view anchor (zoom centre) is stored in pre-geometry source coordinates.
4. "Missing coverage or scale off by more than X%" is what schedules renders.
5. Nothing is ever removed from screen until its replacement covers the same area.

- **Pros:**
  - Removes jumps on zoom-in (the stale and fresh layers agree on placement).
  - Removes stale-wrong-shape images on zoom-out (the coarse layer is re-projected through
    the current crop/guided geometry instead of being drawn at its old place).
  - Removes blank or stuck states (there is always something to draw).
  - It is also the substrate that B needs.
- **Cons:** Tagging plus forward-mapping for every layer. The coarse layer must be refreshed
  when non-geometry edits land (it's stale in content, never in place). The tile cache key
  must separate "content revision" from "placement", or every geometry tick throws all tiles
  away.

### D. Tool-scoped fast pipe + pinned cache below the edited tool (darktable)

How it works:

1. When a tool's controls are active, mark its input as a pinned cache entry, so ticks run
   only that tool and the ones after it.
2. Set a `fast` flag that expensive tools (denoise, sharpen/diffuse, grain, high-quality
   resampling) read to take cheap paths.
3. Abort a stale render at the next tool boundary when params change.

- **Pros:** Cuts per-tick cost for *all* sliders, not just geometry. Works together with A.
  Prism already has prefix caching and generation checks. What's new is pinning the focused
  tool's input against LRU eviction, the per-tool fast flag, and mid-render cancellation (not
  just pre/post-lock checks).
- **Cons:** Fast and final paths can differ visibly (darktable documents "under-processed"
  looks). Each tool needs a reviewed fast variant.

### E. Progressive tile refinement merged into the proxy (Adobe patent)

How it works: the Final render runs in tiles, and each finished tile is downsampled and
written into the displayed proxy texture. Screen updates are batched by time or area so the
sharpening sweeps instead of flickering.

- **Pros:** No single big swap. Sharpness appears as tiles land. Fits Prism's existing
  tiling.
- **Cons:** More compositor state. Mostly a polish layer on top of C.

### Which ones the evidence supports

**Problem 1 (zoom in crop view jumps, zoom-out shows stale or unconstrained image, stuck
UI): C, clearly.**

All three open-source editors separate placement from rendering, and darktable's
implementation addresses the same failure modes. Its comments cite fixed bugs about seams and
growing frames from a stale backbuf lagging a drag (#21606, #21594 in `view.c:1974–1979, 2055`).

The jump on zoom-in matches the signature of a fresh ROI render being placed with a slightly
different transform than the image it replaces (e.g. an anchor recomputed in output space
after the crop/guided geometry changed the frame). darktable avoids this by anchoring in
input coordinates and re-projecting everything. The stale image on zoom-out matches a layer
drawn at its *old* placement and *old* geometry. C's "forward-map each layer through current
params, underlay always present" removes that class.

The "UI stuck until backgrounded" symptom looks like a lost wake-up or a render never being
re-requested. That is a liveness bug. darktable's design avoids it because *paint* requests
work whenever coverage is missing, but it should be diagnosed directly in Prism. This note
doesn't diagnose it.

**Problem 2 (geometry sliders lag, guides outrun the photo): B on top of C, plus D for
everything else.**

The evidence for B as the *primary* mechanism is indirect: darktable's paint-time similarity
re-projection, GIMP's default transform preview, and the observable smooth-and-sharp straighten in
mobile editors [unverified internals]. The vkdt author's Adreno-specific `lod_interact=2`
shows that even a pure-GPU pipeline isn't fast enough per tick on phones. That argues against
A alone.

B also fixes the guide/image desync by construction. A cannot fix it, because the guides will
always be one pipeline-latency ahead. Keep A (Prism's existing Interactive tier) as the
fallback for geometry types B can't express cheaply, and for all non-geometry sliders, with
D's pinned input and fast flags.

E is optional polish.

**Ordering for Prism (suggestion, not a decision):**

1. **C**: geometry-tagged layers, source-space anchor, always-on coarse underlay,
   coverage-driven scheduling. This fixes problem 1 and is the substrate for B.
2. **B** for the geometry tool's sliders and handles in the crop view: a homography for
   rotate, offset, scale and perspective; a mesh if lens distortion is in the same tool.
   Guides share the matrix.
3. **D**: pin the focused tool's input in the prefix cache, add a per-tool `fast` flag and
   cancellation between stack entries.
4. **E** only if the release-time swap is still visible.

Open design questions for the owner (public API or behaviour, not decided here):

- Should B's preview show post-geometry output-space effects (vignette, grain, masks placed
  after geometry) as stale during a drag, or hide them?
- Should crop-view geometry commit per tick (history step per tick) or on release, like
  darktable and vkdt?
