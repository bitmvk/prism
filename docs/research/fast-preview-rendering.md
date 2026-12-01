# Fast preview rendering: how shipping editors do it, and what Prism should adopt

Research note (2026-12-01). Question: how do shipping photo editors make interactive editing
feel instant — especially on phones — and which of those techniques apply to Prism's Android
app? Only the primary-source claims below were checked against docs or source code; anything
not verified is marked **[unverified]**.

Related code (read at the time of writing):
[engine.rs](../../../crates/prism-core/src/engine.rs),
[exec.rs](../../../crates/prism-core/src/exec.rs),
[gpu.rs](../../../crates/prism-core/src/gpu.rs),
[lib.rs (app)](../../../crates/prism-android/src/lib.rs).

---

## 1. What Prism already does

Verified from the code:

| Capability | Where |
| --- | --- |
| Tiled rendering: output split into ≤ `max_tile` (2048 px on Android) textures; tiled and untiled renders are identical (ALIGN grid) | [engine.rs:1009](../../../crates/prism-core/src/engine.rs), [exec.rs:26](../../../crates/prism-core/src/exec.rs) |
| Backward-pass ROI: `requirements()` walks the stack in reverse to find the region each step must produce (halos, geometry inverse-mapping, mask unions), so any `RenderRequest.roi` renders only the visible pixels | [exec.rs:287–461](../../../crates/prism-core/src/exec.rs) |
| Prefix caching: results after each stack entry are cached under a hash of *everything below them + the region*; a render resumes from the deepest cached prefix, so an edit near the top of the stack re-renders only what is above it | [exec.rs:1017–1092, 1121–1224](../../../crates/prism-core/src/exec.rs) |
| Base caching: the source→working base image (raw upload + mosaic tools + white balance + demosaic + resample to render scale) is cached per `(content, working space, raw block, scale, region)` — top-level tone/color edits do **not** re-run the demosaic | [exec.rs:934–1022](../../../crates/prism-core/src/exec.rs) |
| Byte-budgeted LRU caches for cached stack prefixes (64 MB on Android) and uploaded source regions (48 MB on Android); exports run with caching off so they never evict interactive entries | [engine.rs:133–135, 949–983](../../../crates/prism-core/src/engine.rs), [util.rs:25–117](../../../crates/prism-core/src/util.rs) |
| Shader fusion: up to 8 consecutive Pixel tools compile into one WGSL unit; consecutive Geometry tools compose into one resample; filter graphs multi-pass | [exec.rs:1131–1204](../../../crates/prism-core/src/exec.rs), [wgsl/assemble.rs](../../../crates/prism-core/src/wgsl/assemble.rs) |
| Stale-render skipping in the app: a generation counter is bumped on every edit/open; queued workers re-check it before **and** after acquiring the render lock; `poll` drops answers whose generation no longer matches. One GPU render at a time via `render_lock` | [lib.rs:138–143, 187–212, 541–544, 596–618](../../../crates/prism-android/src/lib.rs) |
| Disabled tools are skipped and excluded from work (though their hash still changes cache keys of entries above them) | [exec.rs:1135](../../../crates/prism-core/src/exec.rs) |
| Export paths avoid materializing full-resolution f32 images (`render_cpu_bytes` converts tiles to 8/16-bit as they finish) | [engine.rs:1200–1358](../../../crates/prism-core/src/engine.rs) |
| Output encode (tone map + gamut + dither) runs as a render pass into a color-renderable texture — including directly into an app-provided target via `render(rec, req, into)` with a scissor per tile | [engine.rs:1121–1144, 1694–1782](../../../crates/prism-core/src/engine.rs) |

### The gaps that hurt interaction speed

1. **One preview scale, always full work.** The app renders a fixed 1600 px-long-edge preview
   (`PREVIEW_LONG_EDGE`, [lib.rs:31](../../../crates/prism-android/src/lib.rs)) for every
   parameter change, no matter how small the change or whether the user is mid-drag
   (`render_preview`, [lib.rs:479–500](../../../crates/prism-android/src/lib.rs)).
2. **The raw pipeline runs at full source resolution inside preview renders.** `base()`
   uploads the needed source region at native resolution (R32Float mosaic ≈ 4 B/px — a 48 MP
   raw ≈ 192 MB of GPU memory), runs mosaic tools, white balance and the demosaic at scale
   1.0, and only then resamples to preview scale
   ([exec.rs:890–1015](../../../crates/prism-core/src/exec.rs)). This is cached, so it
   amortizes over top-level edits — but the first render after open, and every raw-block
   edit, pay it in full.
3. **GPU→CPU readback is f32 and the 8-bit conversion is on the CPU.** The encode pass writes
   8-bit tiles into a `Bgra8Unorm` texture, but `read_texture` converts *everything* back to
   `Vec<[f32; 4]>` (16 B/px), and `render_preview` then converts f32→u8 again on the CPU and
   hands bytes to Rune's CPU-composited `Pixels` widget
   ([gpu.rs:244–320](../../../crates/prism-core/src/gpu.rs),
   [engine.rs:1155–1196](../../../crates/prism-core/src/engine.rs)). The readback and CPU
   pass are ~4× larger than needed, and the result is blitted, not GPU-composited.
4. **Working format is `Rgba32Float` everywhere**
   ([wgsl/mod.rs:14](../../../crates/prism-core/src/wgsl/mod.rs)) — 2× the bandwidth and
   cache bytes of half float, on GPUs where bandwidth is the bottleneck.
5. **No progressive/deferred rendering.** Rune's slider callback already receives a
   `done: bool`, and it is ignored (`_done`, [lib.rs:883](../../../crates/prism-android/src/lib.rs))
   — there is no "cheap frame while dragging, quality frame on release".
6. **Tools at default parameters still execute.** Only disabled tools are skipped; a tool
   whose params are exactly the defaults (a no-op) still consumes a dispatch and a cache-key
   link ([exec.rs:1121–1224](../../../crates/prism-core/src/exec.rs)).
7. **The app never uses ROI.** `RenderRequest.roi` is plumbed end-to-end in the engine but
   the app always renders the full preview frame; there is no zoom/pan yet, so this is
   latent, not an active cost.

---

## 2. Techniques from shipping editors

### T1. Proxy / mipmap sources cached at screen resolution

- **darktable** keeps a *mipmap cache* with one sub-cache per scale: 8-bit downscaled mips
  for lighttable thumbnails (`DT_MIPMAP_0..10`), a **float, downscaled buffer "for the
  preview pixelpipe"** (`DT_MIPMAP_F`), and a **float, full-resolution buffer "for the
  full/export pixelpipe"** (`DT_MIPMAP_FULL`). Requests can be *best-effort* — served
  immediately with a smaller mip while the right one loads in a background job — and
  *prefetched* (`DT_MIPMAP_PREFETCH`, `DT_MIPMAP_PREFETCH_DISK`). Source:
  [mipmap_cache.h](https://github.com/darktable-org/darktable/blob/master/src/common/mipmap_cache.h).
- **Lightroom Classic Smart Previews** are "a lightweight, smaller file format, based on the
  lossy DNG file format" — Adobe's numbers: 500 raws = 14 GB originals vs **400 MB** of
  Smart Previews (~1/35); all Develop edits are applied to the preview and synced back when
  the original reconnects. Adobe Help via the Internet Archive:
  [helpx.adobe.com/lightroom-classic/help/lightroom-smart-previews.html](https://web.archive.org/web/20231130040713/https://helpx.adobe.com/lightroom-classic/help/lightroom-smart-previews.html)
  (canonical URL 403s without a session; this is the archived copy).
- **RawTherapee** shows an instant first view straight from the RAW file's embedded JPEG
  ("*reads the full size preview image (at least the biggest one available) from the raw
  file, or the fast demosaiced version if no suitable embedded preview is found*"), and the
  coordinator keeps "a sized down image representation of the full image, that is used when
  panning". Sources:
  [previewimage.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/previewimage.h),
  [improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h).

**Mechanism:** maintain a screen-resolution (or slightly-above) decoded proxy of each photo;
interactive work happens entirely on the proxy; the full-resolution decode is only touched
for export and for 1:1 zoom. Prism already caches the *rendered* base per scale, but it
derives it from a full-resolution raw pipeline each time the base is rebuilt.

### T2. Two pipes (preview vs full) with quality tiers

- **darktable** runs distinct pixelpipe types: the export pipe (full size, full quality,
  slowest), the thumbnail pipe ("optimised for speed... optimisations impact image quality,
  but this is not usually a problem"), the standard darkroom pipe, and a *cut-down* darkroom
  pipe while interacting with modules that show overlays (retouch/crop/liquify) — "this
  pixelpipe excludes some long-running modules (like *diffuse or sharpen*) in order to
  improve responsiveness, but can temporarily make the image look under-processed". The
  inverse option, *high quality processing*, renders the whole image with the export pipe
  and downscales only at the end — "significantly degrade[s] responsiveness". Source:
  [the pixelpipe & module order](https://docs.darktable.org/usermanual/5.6/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/).
- **RawTherapee** has explicit quality tiers in the preview pipeline: `scale`,
  `highDetailPreprocessComputed`, `highDetailRawComputed` — the preview skips raw-side
  high-detail processing that full/detail crops need
  ([improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h)).

**Mechanism:** accept *wrong-ish* pixels during interaction (cheaper demosaic, cheaper or
omitted expensive tools), then reconcile with a full-quality pass when interaction stops.
The "correct at all times" invariant is deliberately relaxed for the preview pipe.

### T3. Viewport-only (ROI) rendering

- **darktable's** standard darkroom pipe "do[es] this by only processing the pixels that are
  visible on-screen – known as the 'region of interest' (ROI)" — with the documented tradeoff
  that neighbouring-pixel-dependent modules look over-sharpened versus the export
  ([the pixelpipe & module order](https://docs.darktable.org/usermanual/5.6/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/)).
- **RawTherapee** is structured around it too: the main preview and detail windows are
  "Crop" objects, "each … process[ing] images too with their own pipeline, but using this
  class' LUT and other precomputed parameters"
  ([improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h)).

**Mechanism:** when zoomed in, render exactly the viewport (+ tool halos), never the
off-screen frame. **Prism's engine already implements this** (backward pass + `roi`), and
its halos (`input_roi`, `halo`) are the same mechanism darktable uses to keep ROI results
close to full-frame results.

### T4. Caching intermediates below the edited tool

- **RawTherapee:** the coordinator precomputes LUTs and other parameters ("Precomputed
  values used by DetailedCrop") so per-crop pipelines do not recompute shared work
  ([improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h)).
- **Core Image:** `CIContextOption.cacheIntermediates` is "a Boolean value to control how a
  Core Image context caches the contents of any intermediate image buffers it uses during
  rendering", and `CIImage.insertingTiledIntermediate()` explicitly inserts "an intermediate
  that is cached in tiles" — usable even when the context-level cache is off. Sources:
  [cacheIntermediates](https://developer.apple.com/documentation/coreimage/cicontextoption/cacheintermediates),
  [insertingTiledIntermediate()](https://developer.apple.com/documentation/coreimage/ciimage/insertingtiledintermediate()).

**Mechanism:** cache pipeline results *below* the point of edit, keyed by their inputs; an
edit invalidates only its own level and above. **Prism already does this** (prefix cache +
base cache, [exec.rs:1017–1092](../../../crates/prism-core/src/exec.rs)) — including
tiling the cache entries implicitly via region-scoped keys.

### T5. Skipping identity tools

darktable's pipe simply does not execute modules that are off (the standard darkroom pipe
processes the ordered module list, disabled modules excluded — the history-stack docs treat
"enabled" as the gate), and Lightroom likewise renders the adjustment set as it is enabled.
[unverified at primary-source level — but the *technique* is uncontroversial and Prism
already skips disabled tools.]

The sharper version — **skip tools whose parameters equal their defaults** (a no-op even
though "enabled") — is what Prism lacks. darktable approximates it with presets/default-off
modules; Prism tools default-on once added. Mechanism: treat `params == defaults` as
identity at plan time, omit the dispatch, and exclude the instance hash from cache keys of
tools above it (so unchanged-but-default tools never break prefix hits).

### T6. Fusing consecutive operations into one kernel

- **Halide:** by default, pointwise producers are *fully inlined* into their consumers ("All
  calls to 'producer' have been replaced with the body of 'producer'"), and schedules let
  you "express fusion in tiles" — computing/storing intermediates at tile granularity
  (`compute_at`/`store_at`, circular buffers via `store_root`). Source: [Tutorial lesson 8,
  "Scheduling multi-stage pipelines"](https://halide-lang.org/docs/tutorial/lesson_08_scheduling_2.html).
- **Prism already fuses** up to 8 consecutive Pixel tools into one WGSL unit and composes
  consecutive Geometry tools into one resample
  ([exec.rs:1131–1204](../../../crates/prism-core/src/exec.rs)) — the same idea, expressed
  by construction instead of by schedule.

### T7. Tone/color evaluated as LUTs

- **RawTherapee** keeps curves as LUTf objects precomputed once in the coordinator and
  reused by every crop pipeline
  ([improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h)).
- **Prism already has the substrate**: a 3D LUT texture + atlas for blob-encoded LUTs, and
  curve-ish tools serialize their tables into the shader
  ([engine.rs:164–202, 771–818](../../../crates/prism-core/src/engine.rs)). The technique
  worth adopting gradually: fold *static chains of tone/color tools* (everything between two
  geometry ops whose params don't change) into a single LUT/blob so the per-frame cost is
  one texture sample instead of N dispatches. High value only when stacks grow; low priority
  now.

### T8. Half-float working formats

- **darktable** documents the cost of the f32 working format: a 20 MP image needs "a 4×32-bit
  floating point cell" ≈ 300 MB per buffer, "at least two buffers" per module, and tiling
  (forced by memory pressure) is "sometimes up to 10× slower"
  ([memory & performance tuning](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/)).
- **RawTherapee** internally uses `Imagefloat` (f32) for full quality but reduced
  representations for the preview (as above).
- **Core Image** intermediates can be cached as tiles precisely to bound the intermediate
  buffer cost ([insertingTiledIntermediate()](https://developer.apple.com/documentation/coreimage/ciimage/insertingtiledintermediate())).

**Mechanism:** fp16 halves bandwidth, cache bytes and readback on mobile GPUs where memory
traffic dominates. Prism's `read_texture` already decodes `Rgba16Float`
([gpu.rs:246–251](../../../crates/prism-core/src/gpu.rs)) and `img_bytes` bills it at 8
B/px ([exec.rs:213–220](../../../crates/prism-core/src/exec.rs)) — the plumbing knows about
fp16; only `WORKING` and the tile textures pin f32.

### T9. Avoiding GPU→CPU readback — present the texture directly

- The endgame on Apple platforms is to hand the GPU-produced texture to the compositor
  without any CPU round-trip; Darkroom 7's rebuilt engine is described as powering "a new
  display system, designed to ensure navigation, zooming, panning, mask editing, and
  cropping are smooth and reliable", with a "fully lossless" render pipeline and photos
  opening "almost instantly" ([Darkroom blog](https://darkroom.co/blog/2025-12-09-render-engine)).
- Pixelmator has been GPU-compositing since 2007 ("the world's first GPU-powered image
  editor", "GPU-powered image processing"
  [2007 announcement](http://web.archive.org/web/20120512103213/http://www.pixelmator.com/blog/2007/05/29/new-mac-company-introduces-the-worlds-first-gpu-powered-image-editor/));
  its modern internal pipeline is **[unverified]** (the site's engineering posts are gone
  after the Apple acquisition).
- **Affinity Photo for iPad** claims "120fps pan & zoom … on the latest iPads"
  ([Serif iPad page, archived](http://web.archive.org/web/20181220232252/https://affinity.serif.com/en-us/photo/ipad/));
  the Metal/async-compute mechanisms behind it are **[unverified]** in public writing.
- **Prism's reality:** Rune's `NativeSurface` composited widget supports zero-copy
  IOSurface input on macOS and D3D shared textures on Windows, but *not* on Android — there
  it takes CPU byte frames (`push_bytes`, Bgra/NV12)
  ([rune/src/native_surface/mod.rs](file:///home/vivek/.cargo/git/checkouts/rune-c9b805e9ed8a3730/ba5e7c8/crates/rune/src/native_surface/mod.rs)).
  So true zero-copy display on Android needs a new Rune path. The cheap 80% win: the engine
  already encodes 8-bit tiles into a color-renderable texture — read those back as **u8**
  (4 B/px instead of 16) and skip the CPU f32→u8 conversion entirely.

### T10. Progressive refinement: coarse while interacting, full on release

- **darktable's cut-down pipe during overlay-module interaction** (above) is exactly this
  pattern at tool granularity; **high quality processing** is its release-time counterpart
  ([the pixelpipe & module order](https://docs.darktable.org/usermanual/5.6/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/)).
- Lightroom's desktop/mobile behavior of rendering a quick approximation during slider
  movement and refining on settle is widely reported but **[unverified]** in Adobe's public
  docs.
- darktable's performance tuning documents the interaction-side stakes: even "short-term
  stalls of the pixelpipe can easily become a bottleneck" during interactive work, and its
  "micro nap" parameter exists solely so the GPU can "catch its breath" for GUI updates when
  panning, zooming or moving sliders
  ([memory & performance tuning](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/)).

**Mechanism:** while a control is being dragged, render a small fraction of the pixels
(coarse scale and/or ROI around the edit); on release (`done`), render the full-quality
frame and swap it in. Key detail: **keep displaying the last full-quality frame during the
drag** rather than downgrading the screen, so the coarse pass is invisible except as faster
update cadence.

### T11. Frame coalescing / cancellation

- **Prism already coalesces**: generation bumps + pre/post-lock staleness checks + one
  answer per slot mean a drag that emits 30 parameter changes produces at most one GPU
  render per render-lock interval, and queued jobs bail before doing GPU work
  ([lib.rs:187–212](../../../crates/prism-android/src/lib.rs)).
- **darktable** adds scheduling knobs for the same goal (asynchronous OpenCL mode "runs the
  pixelpipe asynchronously and tries to use as few interrupts/events as possible"; micro-nap
  for GUI smoothness; GPU/CPU advantage hint to avoid pathological fallbacks)
  ([memory & performance tuning](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/)).

### T12. Prefetching and stand-ins

- **darktable** prefetches mipmaps in background jobs and serves a smaller mip as a stand-in
  when the exact one isn't loaded
  ([mipmap_cache.h](https://github.com/darktable-org/darktable/blob/master/src/common/mipmap_cache.h)).
  Relevant to Prism once a photo browser exists; a no-op for the single-photo editor today.

---

## 3. Editors without a verifiable primary source

- **Snapseed** — no public engineering documentation of its rendering pipeline was found.
  Observable behavior only: live slider updates with instant feel. Everything above about
  Snapseed specifically is **[unverified]**.
- **Halide (the app)** and **Darkroom** internals: Darkroom's *published* claims (rebuilt
  engine, lossless, instant slider response even zoomed in, 8K real-time video) are
  quotable from their blog, but the implementation details ("we'll share the nerdier
  details later") have not been published — mechanisms **[unverified]**.
- **Affinity Photo (iPad)**: only the marketing page's 120 fps claim is verified; internal
  Metal pipeline descriptions circulating online are **[unverified]**.
- **Photomator/Pixelmator**: GPU-first heritage verified (2007 announcement); current
  pipeline internals **[unverified]**.

---

## 4. Mapping onto Prism, ranked by expected speedup ÷ effort

Baseline to keep in mind: after the first render, a top-level tone edit hits the base and
prefix caches, so the steady-state cost of an edit is roughly *pixels from the edit point
upward at 1600 px* + *f32 readback* + *CPU u8 conversion* + *Pixels blit*. First open and
raw-block edits pay the full-resolution raw pipeline (~192 MB mosaic upload + demosaic for a
48 MP raw).

| # | Technique | Prism status | Expected effect | Effort |
| --- | --- | --- | --- | --- |
| 1 | Two-scale progressive rendering (coarse during drag, full on `done`, keep last full frame on screen) | Missing (slider `done` ignored) | ~10× fewer pixels during drags at 1600→500 px; makes drags feel live even with heavy stacks | **Low** — app-only change |
| 2 | Preview-scale raw pipeline (demosaic at preview resolution; full-res only for export/1:1) | Missing (base() always full-res) | ~10–40× faster first render & raw edits on raws (pixels demosaiced drop from 48 MP to ~2 MP) | **Medium** — new path in `base()`, quality tradeoff documented like darktable's thumbnail pipe |
| 3 | 8-bit readback of the already-encoded 8-bit tile texture; skip CPU f32→u8 | Missing (f32 readback + CPU convert) | ~4× less GPU→CPU traffic; removes a 2 MP CPU pass per frame; small allocations | **Low** — new read fn + `PreviewOut` carries u8 |
| 4 | Half-float working format (`WORKING` → `Rgba16Float`) on mobile | Plumbing exists; format pinned to f32 | ~2× bandwidth + 2× effective cache budget (evictions matter on 64 MB Android budget) | **Medium** — format plumbing + precision audit |
| 5 | Skip tools whose params equal defaults (exclude from dispatch and from cache keys above) | Only disabled tools skipped | Cheaper first renders; default-param stacks stop breaking prefix cache hits | **Medium** — identity check per tool, cache-key care |
| 6 | ROI/viewport rendering for zoomed editing | Engine complete; app renders full frame | Renders viewport px only when zoomed (the darktable darkroom behavior) | **Low engine / Medium app** — do when zoom ships |
| 7 | Prefix-cache eviction policy for multi-scale renders (coarse scale entries share the budget) | Works but interacts with #1 | Keeps drag frames from evicting the full-scale base | **Low** — piggyback on #1 |
| 8 | Fold static tone/color runs into one LUT | Substrate exists (3D LUT texture) | N dispatches → 1 sample; only pays off on long static stacks | **High** — defer |
| 9 | Zero-copy display via a Rune Android shared-texture path | Rune supports it on macOS/Windows only | Removes the final 2 MB blit/frame; smoothest possible display | **High** — upstream Rune work; revisit after 1–3 |
| 10 | Prefetch/stand-in mips for a photo browser | Not applicable yet | Instant browsing | Later |

### Top 5 recommendations

1. **Two-scale progressive rendering** (T10): use Rune's existing `done` flag — coarse scale
   while dragging, full 1600 px on release, always displaying the last full-quality frame
   during the drag. Cheapest change, biggest felt difference.
2. **Preview-scale raw pipeline** (T1+T2): demosaic/raw-tools at preview resolution for the
   interactive pipe, keep the full-resolution path for export and 1:1 zoom — the
   darktable/RawTherapee structure, applied to Prism's `base()`.
3. **8-bit readback** (T9-lite): the encode pass already produces an 8-bit texture; read it
   back as u8 and skip the CPU conversion.
4. **Half-float working format on mobile** (T8): halves bandwidth and doubles the effective
   byte budget of both LRUs.
5. **Default-param (identity) tool skipping** (T5): keeps prefix cache hits intact for
   default-laden stacks and shortens first-open renders.

Deferred until they have a consumer: ROI zoom rendering (needs a zoom UI), LUT folding of
static stacks, zero-copy Rune display on Android, prefetching for a browser view.

### Sources

- darktable user manual 5.6: [the pixelpipe & module order](https://docs.darktable.org/usermanual/5.6/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/), [memory & performance tuning](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/)
- darktable source: [src/common/mipmap_cache.h](https://github.com/darktable-org/darktable/blob/master/src/common/mipmap_cache.h)
- RawTherapee source: [rtengine/previewimage.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/previewimage.h), [rtengine/improccoordinator.h](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.h)
- Adobe Lightroom Classic Help (Internet Archive copy; live page 403s): [Smart Previews](https://web.archive.org/web/20231130040713/https://helpx.adobe.com/lightroom-classic/help/lightroom-smart-previews.html)
- Apple Core Image: [CIImage.insertingTiledIntermediate()](https://developer.apple.com/documentation/coreimage/ciimage/insertingtiledintermediate()), [CIContextOption.cacheIntermediates](https://developer.apple.com/documentation/coreimage/cicontextoption/cacheintermediates)
- Halide: [Tutorial lesson 8 — Scheduling multi-stage pipelines](https://halide-lang.org/docs/tutorial/lesson_08_scheduling_2.html)
- Darkroom blog: [Darkroom 7 render engine](https://darkroom.co/blog/2025-12-09-render-engine)
- Pixelmator (Internet Archive copy): [2007 GPU-powered image editor announcement](http://web.archive.org/web/20120512103213/http://www.pixelmator.com/blog/2007/05/29/new-mac-company-introduces-the-worlds-first-gpu-powered-image-editor/)
- Affinity Photo iPad (Internet Archive copy): [Serif product page](http://web.archive.org/web/20181220232252/https://affinity.serif.com/en-us/photo/ipad/)
- Rune `NativeSurface` (local checkout, zero-copy paths per platform): `crates/rune/src/native_surface/mod.rs`
