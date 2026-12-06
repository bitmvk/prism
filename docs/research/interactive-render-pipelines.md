# Interactive render pipelines: keeping slider drags and zoomed views responsive

Research note (2026-12-06), on branch `display-warp` at `5d67a8d`.

**Question:** how do fast photo editors keep slider edits and zoomed views responsive on
phones, and should Prism's preview pipeline move that way? Four planned fixes are checked
against the findings:

- (a) render zoomed tiles at the resolution actually displayed
- (b) drop the duplicate coarse pass
- (c) let a started render finish during a drag (latest-wins queue)
- (d) during a drag, render only the dragged tool and the tools above it, on a cached copy
  of what is below

This note builds on three earlier ones and doesn't repeat them:
[fast-preview-rendering.md](fast-preview-rendering.md) (proxies, quality tiers, fusion,
LUTs), [zoom-and-geometry-feedback.md](zoom-and-geometry-feedback.md) (darktable's
re-projected buffers and preview underlay, vkdt's interaction LOD, the Adobe progressive
refinement patent) and [crop-zoom-render-path.md](crop-zoom-render-path.md). The new
material here is about **scheduling**: when to cancel, what resolution to render, what to
cache during a drag, and how compute shares the GPU with the UI.

Evidence tags:

- **[src]**: read in source code, at the commit or branch named.
- **[doc]**: stated in official documentation or by the vendor.
- **[bug]**: stated by a vendor engineer in a public bug tracker.
- **[inferred]**: my own reasoning from code or measurements, not stated anywhere.
- **[unverified]**: reported elsewhere, but no primary source found.

Source snapshots: darktable `master` at `71da58b`; RawTherapee `dev` branch as of
2026-12-06. Line numbers refer to those snapshots.

---

## 0. TL;DR

1. **Nobody abandons work forever during a drag.** RawTherapee lets the running update
   finish, then runs the newest parameters once (latest-wins) [src]. darktable cancels
   between modules, but it deliberately ignores the cancel in three cases: the run started
   less than half an average run ago, the pipe is already past `colorout`, or the pipe hasn't
   reached the edited module yet. Its low-res preview pipe is never cancelled for a
   parameter change [src]. Prism's "always abandon" is the outlier, and it explains the
   measured starvation. **(c) is right.** Keep abandonment for long Final and coarse renders,
   not for the interactive tier.
2. **darktable renders the zoomed view at exactly the displayed scale**: the visible ROI
   × 1.2 margin, with no power-of-two pyramid [src]. RawTherapee uses integer subsampling
   and renders at full resolution anywhere between 50 % and 100 % zoom, the same waste
   Prism has [src]. **(a) is right.** The simplest version keeps the tile pyramid and puts
   √2 between levels instead of 2, matching the `proxy_step` convention `exec.rs` already
   uses. That caps overdraw at 2× (now 4×). The measured case drops from 6.5 MP to about
   3.7 MP. Exact-scale rendering drops it to about 2.3 MP.
3. **Every editor shows a whole-image low-res layer under the detailed one while the
   detail is missing** (darktable's preview pipe, RawTherapee's "rough image") [src]. Prism
   already keeps its fit layer and older-revision tiles mounted. A separate coarse tile
   pass adds little. **(b) is right**: drop it, and let the Interactive tier be the coarse
   render during a drag.
4. **(d) mostly exists already.** Prism caches each step's output, keyed by everything
   below it plus the region. What breaks it is the cache budget, not the design: one zoomed
   6.5 MP `Rgba16Float` intermediate is 52 MB, against Android's 64 MB budget. Every step of
   a drag also writes outputs above the dragged tool that will never be read again, and
   those writes evict the one entry that matters. darktable marks the edited module's input
   cache line "important" [src]. **So (d) should become: pin the dragged tool's input, and
   don't cache outputs above it during the gesture.** No new "preview-size copy" mechanism
   is needed.
5. **A long GPU job does block the UI, and only Prism can fix that.** On a single queue,
   submissions run in order. wgpu gives one queue per device. Mobile GPUs preempt only at
   draw, bin or submission boundaries [doc], and a running compute thread can't be
   interrupted [doc]. Prism submits each fused step as one dispatch over the whole region,
   and waits for the GPU only once, at the end of the render [src]. Two consequences:
   - A UI frame submitted mid-render waits behind every dispatch already queued.
   - The "abandon between stack entries" check runs on the CPU while encoding. It may fire
     after most of the GPU work is already queued, so it may save much less GPU time than
     it seems to [inferred, needs a measurement].

   The fix is to split dispatches into bands of a few milliseconds each and pace their
   submission.

---

## 1. Prism today (confirmed in code)

| Claim from the brief | Confirmed | Where |
| --- | --- | --- |
| Drag renders the fit preview at `Quality::Interactive`, 800 px long edge; release renders Final at 1600 px | yes | `INTERACTIVE_LONG_EDGE = PREVIEW_LONG_EDGE / 2.0` ([render.rs:12](../../crates/prism-editor/src/render.rs)); scale chosen in `render_preview_with` ([render.rs:1430](../../crates/prism-editor/src/render.rs)) |
| A Quick 400 px pass runs first when fit renders are slow | yes, for a Final render with the last fit render > 100 ms | `QUICK_LONG_EDGE`, `PROGRESSIVE_THRESHOLD_MS` ([render.rs:15, 20, 922](../../crates/prism-editor/src/render.rs)) |
| Zoomed edits render tiles at the next pyramid level at or above the displayed size; levels are power-of-two | yes. Level 0 is the 1600 px fit scale, and each level doubles up to 1.0 | `Pyramid::new`, `level_scale`, `target_level` ([tiles.rs:97–144](../../crates/prism-editor/src/tiles.rs)) |
| A coarse pass at the level below runs first when the last zoomed render was slow | yes, as a separate `TileBatchJob` at `level - 1`, `Quality::Quick`, before the target level | `schedule_tiles` step 0 ([render.rs:455–480](../../crates/prism-editor/src/render.rs)) |
| Renders are serialized by a render lock; a newer edit abandons a running render between stack entries | yes. `stale()` is checked before each top-level entry and returns `EngineError::Abandoned` | [exec.rs:2762](../../crates/prism-core/src/exec.rs) |
| Each stack step's result is cached under (everything below + region) | yes. Each step's output is `cache_put` under `keys[i]`, and lookup resumes from the deepest hit | `Exec::run`, `stack_indexed` ([exec.rs:2548–2640, 2870–2879](../../crates/prism-core/src/exec.rs)) |
| UI and engine share one wgpu device/queue | yes. `request_device` returns one queue; each dispatch is its own `queue.submit`; the render waits on the GPU once at the end | [gpu.rs:153–168](../../crates/prism-core/src/gpu.rs), [exec.rs:1223](../../crates/prism-core/src/exec.rs), [engine.rs:2048](../../crates/prism-core/src/engine.rs) |

Two details the brief didn't mention, both of which matter below:

- **An abandoned render still leaves its finished steps in the cache.** `cache_put` runs
  after every step, and the stale check runs before the next one. Each restart therefore
  resumes from the last step that finished, so prefix reuse already works across
  abandonment, as long as the entries survive the LRU.
- **Pyramid geometry for the measured photo.** With a 6000 px long edge, the fit scale is
  1600 / 6000 = 0.267, so the levels are 0.267, 0.533 and 1.0. At a displayed scale of about
  0.59, `target_level` picks 1.0. That is (1 / 0.59)² ≈ 2.9× the needed pixels, matching the
  measured "35 % of 6.5 MP". The worst case, just above 0.533, is about 3.5×. With a 2×
  step between levels the bound is 4×.

---

## 2. Findings per editor and technique

### 2.1 darktable [src, doc]

**Cancellation is deliberately partial.** This is the main new finding.

- `dt_dev_process_image` ([develop.c:288–314](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/develop.c#L288-L314)):
  when a parameter changes while the full pipe is running, darktable first checks
  `_inside_pipe_ui_frame`. If less than **half the averaged pipe runtime** has passed since
  the run started, it does nothing: no cancel and no new job. The comment says: "For fast UI
  visualizing of processed pipe data we don't shutdown a running pipe if the timespan from
  last start is less than half of averaged pipe runtime. This possibly avoids superfluous
  piperuns thus less cache pressure." Otherwise it sends `DT_DEV_PIXELPIPE_STOP_DATA`. The
  average is an 8-run moving average (`DT_DEV_AVERAGE_DELAY_COUNT`, `develop.c:59, 633`).
- The job loop restarts after a run finishes if `pipe->changed` is set
  (`develop.c:976–1003`). A run that was left alone therefore picks up the newest parameters
  when it ends. That is latest-wins with a single pending slot.
- Even after a stop request, `_module_pipe_stop`
  ([pixelpipe_hb.c:1590–1640](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/pixelpipe_hb.c#L1590-L1640))
  ignores it and keeps going in three cases:
  - **late**: the pipe is at or past `colorout`, so the remaining work is small;
  - **visual**: the pipe is in fast-pipe or mask-display mode;
  - **early**: a `STOP_DATA` arrives while the pipe is still *below* the module being
    edited. That work is valid and will be cached. The comment notes that this "happes when
    dragging a slider on systems without fast OpenCL graphics".
- `dt_dev_process_preview` (the low-res whole-image pipe, `develop.c:316–321`) just queues
  a job. It never cancels the running preview run, so the low-res view always completes.
- The `STOP_*` modes and their cache handling are documented in
  [pixelpipe_hb.h:160–200](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/pixelpipe_hb.h#L160-L200).
  `STOP_DATA` writes the input `cl_mem` back to the host "for a faster restart". `STOP_ZOOM`
  keeps cache lines because "we might get back to last zoom setting pretty soon".

**Resolution when zoomed: exact displayed scale, ROI only.** In `dt_dev_process_image_job`
([develop.c:913–930](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/develop.c#L913-L930)):

- `scale = dt_dev_get_zoom_scale(...) * port->ppd`, i.e. the displayed scale × the HiDPI
  factor;
- the window is `port->width * ppd * anticipate_move / closeup` (default
  `anticipate_move` 1.2, see the earlier note).

There are no pyramid levels: the full pipe renders the visible region × 1.2 at exactly the
displayed scale. The low-res preview pipe is painted underneath whenever the detailed buffer's
scale differs from the current zoom by more than 9 % (the earlier note, §1.1c).

**Cache.** The input of the focused module is marked "important" in the pixelpipe cache
(earlier note, §1.1i). Each tick therefore resumes there.

**Throttle for the GUI.** The "micro nap" setting lets the GPU "catch its breath" for GUI
updates ([memory & performance tuning, doc](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/)).
It is evidence that compute starving the UI is a known problem, even on desktop OpenCL.

### 2.2 RawTherapee [src]

- **Latest-wins, never abandon.** `ImProcCoordinator::process`
  ([improccoordinator.cc:3517–3594](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.cc))
  loops `while (changeSinceLast)`. Each pass takes the newest `nextParams`, clears the change
  mask and runs `updatePreviewImage` to completion. `endUpdateParams` only ORs new change
  flags into `changeSinceLast` and starts the thread if it is idle (`:3612–3619`). A drag
  therefore produces "run, run with the newest parameters, run with the newest parameters…",
  and every run finishes and is shown.
- The detail (zoomed) window does the same: `Crop::fullUpdate` loops
  `while (newUpdatePending)` ([dcrop.cc:2262–2293](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/dcrop.cc)).
- **Change flags pick the restart point.** The `refreshmap.h` actions (earlier note, §1.3b)
  restart processing at the first affected stage. RawTherapee's version of the prefix cache
  is a fixed set of stage buffers, not a keyed cache.
- **Zoomed resolution is integer subsampling.** Below 100 % the zoom steps are 10/s for
  s = 11…100 ([cropwindow.cc:150–170](https://github.com/Beep6581/RawTherapee/blob/dev/rtgui/cropwindow.cc)),
  and the processing `skip` is `zoom / 10`
  ([crophandler.cc:439](https://github.com/Beep6581/RawTherapee/blob/dev/rtgui/crophandler.cc)).
  Anywhere from 50 % to 91 % it processes at skip 1 (full resolution) and downsamples for
  display. That is the same overdraw Prism has. RawTherapee is a CPU app that tolerates it;
  it is not a model to copy here.
- **Rough fallback.** A rough whole-image preview is painted while detail is missing
  (earlier note, §1.3a).

### 2.3 vkdt [src] (from the earlier note, §1.2)

vkdt is an all-GPU Vulkan pipeline, the closest relative of Prism. During interaction it
drops to a lower LOD (`lod_interact`). The default is **2 on Qualcomm GPUs, 1 elsewhere**:
the author found Adreno phones needed half resolution during interaction even with
everything on the GPU.

### 2.4 Adobe: Lightroom Classic, Camera Raw, Lightroom Mobile, Photoshop Express

- **Smart Previews** [doc]: a "lightweight, smaller file format, based on the lossy DNG
  file format". Develop edits apply to them when the original is offline
  ([archived help page](https://web.archive.org/web/20231130040713/https://helpx.adobe.com/lightroom-classic/help/lightroom-smart-previews.html),
  also cited in [fast-preview-rendering.md](fast-preview-rendering.md)). Lightroom Classic
  also has a Performance preference, "Use Smart Previews instead of Originals for image
  editing". Users report it falls back to the original at 100 % zoom; that comes from
  community threads → [unverified] as product behaviour.
- **GPU FAQs** [doc]: Lightroom Classic offers separate switches for "Use GPU for
  Display", "for Image Processing" and "for Export"
  ([Lightroom Classic GPU FAQ, archived 2026-03](http://web.archive.org/web/20260311053532/https://helpx.adobe.com/lightroom-classic/kb/lightroom-gpu-faq.html)).
  The Camera Raw FAQ describes "Image processing while you edit: Using Process Version 5,
  most adjustments are GPU accelerated … can improve how fast you view results as you move
  the Texture slider". It also says that without a GPU, Camera Raw supports "Opening and
  displaying photos with settings at fit-view zoom only"
  ([Camera Raw GPU FAQ, archived 2026-05](http://web.archive.org/web/20260503145208/https://helpx.adobe.com/camera-raw/kb/acr-gpu-faq.html)).
  The display path and the processing path are separate stages that can be accelerated
  independently. Neither page describes a low-res pass during a drag.
- **Progressive refinement patent** US 8,885,208 [doc: patent]: a low-res proxy is shown
  first, finished high-res tiles are downsampled into the shown proxy, and display updates
  are deferred until a time or area threshold is crossed (earlier note, §1.6). The patent
  doesn't prove that a product ships it.
- **Lightroom Mobile, Photoshop Express**: no primary source on render scheduling
  [unverified]. That Lightroom renders softer while a slider moves comes only from user
  forum reports.

### 2.5 Google: Snapseed, Pixel editor, Halide-lang, HDR+

- **Snapseed and the Pixel / Google Photos editor**: no engineering write-up found
  [unverified].
- **Bilateral Guided Upsampling** (Chen, Adams, Wadhwa, Hasinoff; SIGGRAPH Asia 2016)
  [doc: paper]: "Given a low-resolution reference input and output pair, we model the
  operator by fitting local curves … We can then produce a full-resolution output by
  evaluating these low-resolution curves on the full-resolution input"
  ([Google Research](https://research.google/pubs/bilateral-guided-upsampling/)).
- **HDRNet** [doc: paper] uses the same idea with a learned operator: the network
  "consumes a low-resolution version of the input image" and applies upsampled affine
  transforms "to the full-resolution image", "in milliseconds" on a phone
  ([arXiv 1707.02880](https://arxiv.org/abs/1707.02880)).
- **Relevance to Prism.** Both papers make expensive *spatial* operators cheap at full
  resolution: compute at low resolution, then apply a cheap per-pixel transform at high
  resolution. That only fits Prism's heavy local tools (clarity/texture-like filters,
  dehaze) as a future fast mode. It isn't needed for the scheduling fixes here.
- **Halide-lang**: its scheduling model (tiling plus `compute_at` fusion) is covered in
  [fast-preview-rendering.md §T6](fast-preview-rendering.md). Nothing it publishes covers
  interactive cancellation.

### 2.6 Mobile apps: VSCO, Darkroom, Photo Lab, Pixelmator Photo/Photomator, Halide

- **Darkroom 7** (iOS) [doc: blog, marketing level]: "Tools like Clarity, Highlights, and
  Shadows, traditionally heavy operations, now respond instantly, even when zoomed in", and
  "Images and thumbnails now render at their highest possible quality at all times"
  ([blog, 2025-12-09](https://darkroom.co/blog/2025-12-09-render-engine)). The post gives no
  mechanism and promises "nerdier details later". Rendering at full quality all the time
  suggests Darkroom does *not* rely on a visible low-res tier on recent iPhones
  [inferred].
- **VSCO**: the only primary source is a job posting for its "Reflex" GPU engine. It
  lists memory pressure, cache eviction, and separate editor, batch and export paths as
  mobile concerns. It was seen only in a search result and not fetched → [unverified].
- **Pixelmator Photo / Photomator**: the store listing and marketing say "Metal, Core ML,
  and Core Image". No write-up on the pipeline [unverified]. Core Image's ROI pull and
  intermediate caching are covered in the earlier notes.
- **Photo Lab**: nothing found.
- **Halide** (the camera app) is a capture app, not an edit-stack editor. It isn't
  relevant here.

### 2.7 GPU preemption and keeping the UI responsive on a shared GPU

- **Adreno preempts only at boundaries** [doc]: "Preemption can only occur at certain
  boundaries". The levels are submission, bin or draw, and draw; the upstream msm driver
  uses level 1 ([Linux kernel, MSM Preemption](https://www.kernel.org/doc/Documentation/gpu/msm-preemption.rst)).
  This covers switching *between rings* (priority levels). Within one ring, submissions run
  in order. Android's own Qualcomm kernel driver (kgsl) may differ [unverified].
- **Mali** [doc: Arm blog, 2018]: "Vertex and compute workloads cannot run concurrently. If
  we have long-running COMPUTE workloads, this can block VERTEX work from happening later,
  and that in turn will block FRAGMENT from working." A higher-priority Vulkan queue can
  preempt
  ([Arm, compute post-processing on Mali](https://developer.arm.com/community/arm-community-blogs/b/mobile-graphics-and-gaming-blog/posts/using-compute-post-processing-in-vulkan-on-mali)).
- **Preemption granularity in general** [secondary, an engineer's explainer]: latency "is
  going to be dictated by the maximum length of a single Draw or Dispatch", and "threads
  always run to completion once assigned to a shader core"
  ([MJP, GPU Preemption](https://therealmjp.github.io/posts/breaking-down-barriers-part-4-gpu-preemption)).
- **Apple on WebGPU submission size** [bug]: "each submitted command buffer should take
  several milliseconds of work … Normally its only necessary to split when you have a GPU /
  CPU sync point". The reporter concluded: find a batch size that pipelines CPU encoding with
  GPU execution, "and block on each submission"
  ([WebKit bug 311598](https://bugs.webkit.org/show_bug.cgi?id=311598)).
- **wgpu exposes one queue per device**: `request_device` returns a single `Queue`.
  WebGPU and wgpu 30 (Prism's version) have no queue priorities. Engine and UI work in one
  process share that queue, so OS-level preemption doesn't help between them [inferred from
  the API].
- **Inferred for Prism** [inferred]:
  - A UI frame that wgpu submits while the engine is mid-render runs only after every engine
    dispatch already submitted.
  - The UI's frame time is therefore at least the GPU time of the longest *run of
    dispatches submitted without a wait*.
  - Prism's render loop submits every dispatch without waiting and waits once at the end,
    so a 4.75 s zoomed render can hold the UI's next frame for most of 4.75 s.
  - On a software GPU this shows up as slowness. On a phone it shows up as dropped frames or
    a frozen UI.
  - A second wgpu `Device` for the engine would give the driver two contexts to schedule
    between. But wgpu can't share textures across devices, so every result would need a
    copy through the CPU: about 3.4 MB per 800 px frame, much more for zoomed tiles. Mobile
    drivers may also not give the second context lower priority. Not worth trying first.

---

## 3. Common patterns

1. **Two layers on screen**: a cheap whole-image layer that is always complete (darktable's
   preview pipe, RawTherapee's rough image, Prism's fit layer), and a detailed layer for the
   viewport drawn over it once ready. The low-res layer is never cancelled. The detailed
   layer may be.
2. **Render at the displayed resolution, for the visible region plus a margin**: exact
   scale in darktable (× 1.2 margin). Coarse integer or power-of-two steps (RawTherapee,
   Prism) waste up to 4× the pixels.
3. **Progress is guaranteed during a gesture.** The running job finishes and the newest
   parameters run next (RawTherapee always; darktable when the run is young, nearly done,
   or still below the edit). Cancelling is reserved for work that is clearly stale *and*
   expensive to finish.
4. **Each tick does as little work as possible**: the edited tool's input is cached and
   protected (darktable's "important" cache line, RawTherapee's stage buffers). Some editors
   also have a per-tool fast mode during interaction (darktable fast pipe, vkdt
   `lod_interact`, Krita Instant Preview; see the earlier notes).
5. **Interaction resolution adapts to the hardware**: vkdt halves it on Adreno. darktable
   times each pipe run (`average_delay`) and uses that to decide whether to cancel.
6. **GPU work is submitted in slices of a few milliseconds** so other work can run between
   them. This is general GPU guidance (Apple on WebGPU, Arm on Mali, the kernel's preemption
   rules), not something any photo editor documents.

---

## 4. Recommendation for Prism

Ordered by gain ÷ risk. None of these touch the public API.

### Step 0: measure two things on the phone first (no behaviour change)

1. **Whether abandonment actually saves GPU time.** Log, for one render, the CPU time when
   the last dispatch was submitted and the time when `gpu.wait()` returns. If submission ends
   much earlier than completion, the CPU-side `stale()` check rarely fires before the work is
   queued. (c) and the pacing in step 5 then matter even more.
2. **UI frame time during a heavy zoomed render** on the phone. The existing perf probe
   (`5d67a8d`) counts renders per drag step. Add the longest UI frame gap. The numbers in
   the brief come from a software GPU, and a phone's ratio of compute to frame time is
   different.

### Step 1: (b) drop the coarse tile pass

- **Change**: remove step 0 of `schedule_tiles`, the `level - 1` `Quality::Quick` batch.
  Keep the unsettled-crop variant only if crop needs it. Better still, make that one use the
  Interactive tier too, see step 3.
- **Why**: Prism already keeps the fit layer and older-revision tiles mounted under the
  target level (`stage.rs:1574–1594`), which is the low-res layer of pattern 1. The coarse
  pass costs a full extra render (about ¼ of the target's pixels with 2× steps), and the
  sharp pass can't start until it finishes, because it holds the render lock.
- **Gain**: the time to a sharp image drops by the coarse pass's duration.
- **Risk**: on a slow phone, zoomed edits after release show the stale fit layer longer
  before the sharp pass lands. Step 3 covers drags, and step 2 makes the sharp pass about
  2× cheaper, which more than makes up for it.

### Step 2: (a) render zoomed tiles near the displayed resolution

There are two ways to do it. I recommend **A first**.

- **A. Space levels at √2 instead of 2.**
  - Change: `level_scale = fit_scale · √2^L`, capped at 1.0. `max_level` grows to about 4
    for a 6000 px photo. Everything else in the tile machinery stays (grid, slots, cache,
    margin ring).
  - Bounds: overdraw is at most 2× instead of 4×; for zoom levels spread evenly in log
    scale it averages about 1.4×.
  - Measured case (display scale 0.59): the level becomes 0.754 instead of 1.0. That is
    6.5 MP → about 3.7 MP, ≈ 2.7 s instead of 4.75 s if time scales with pixels.
  - It matches `proxy_step`, which already spaces proxies at √2 (`exec.rs`,
    `proxy_steps_are_powers_of_sqrt2`).
  - Consider making the spacing a constant (levels per octave = 2) so that 4 can be
    measured later (≤ 1.41× overdraw).
- **B. Exact displayed scale, as darktable does.**
  - Change: render the viewport ROI × a small margin at exactly the zoom scale, as one
    "view" texture rather than pyramid tiles. Keep pyramid tiles only as an underlay or
    pan cache.
  - Gain: 6.5 MP → about 2.3 MP (≈ 1.7 s).
  - Cost: a cached render at one zoom can't be reused at a nearby zoom, so every pinch
    settle re-renders. It also replaces the per-tile `edit_rev` uniformity logic in
    `stage.rs` with a different one.
  - Worth it only if A's 1.4× average overdraw still shows on the phone.
- **Rule for both**: Final renders at or above the displayed scale. Interactive (during a
  drag) may render one step *below* it and be upscaled; vkdt halves resolution on Adreno, so
  this is accepted practice.

### Step 3: (c) latest-wins during a drag; abandon only expensive stale work

Rules, mapped onto the existing render lock and `Quality`:

| Running | New request | Do |
| --- | --- | --- |
| Interactive | Interactive (next drag tick) | **Let it finish and show it.** Replace the single pending slot with the newest request. Don't bump the abandonment generation for it. |
| Interactive | Final (release) | Let it finish if it's short (the normal case once steps 2 and 4 land). Then run Final. |
| Final / Quick / margin tiles | anything newer | **Abandon**, as now. These are long, and finishing them shows a stale image. |

- **Why**: RawTherapee runs pure latest-wins. darktable avoids cancelling when the run is
  young or nearly done (§2.1). Pure abandonment starves whenever a render takes longer than
  the gap between ticks, which is exactly what was measured.
- **Gain**: a continuous drag always shows updates, at one frame per Interactive render
  time instead of zero.
- **Risk: lag.** What's shown trails the finger by up to 2 render times (the one finishing
  plus the next). This is acceptable only if Interactive renders are short. Hence step 4,
  and an **adaptive Interactive scale**:
  - Keep a moving average of ms per megapixel for Interactive renders; darktable keeps an
    8-run average.
  - Pick the next Interactive scale so the predicted time stays under a budget (say
    50–80 ms), between Quick's 400 px and Interactive's 800 px.
  - When zoomed, apply the same rule as the "one level below displayed" choice in step 2.
- **Implementation note**: today `generation` serves both "is this answer stale?" (the
  `poll` dedup) and "abandon now". Split them. An Interactive render must not abandon
  itself because a newer Interactive request arrived, but its answer must still lose to a
  newer *Final* answer of the same revision. `Quality`'s ordering already gives that.
- **Optional, darktable's "early" rule**: when the running render hasn't yet reached the
  edited tool, letting it continue costs nothing, because the steps below are valid and
  get cached. This only matters if Final keeps abandoning.

### Step 4: (d) pin the dragged tool's input; skip caching outputs above it during a gesture

- **What already exists**: the step cache already lets a drag tick resume at the dragged
  tool. Both the fit path (`develop_at(fit_proxy_scale)` + the 800 px Interactive scale)
  and the tile path key entries by region and scale.
- **Why it fails**:
  - The cache is a byte-budgeted LRU: 64 MB on Android (`exec.rs` test comment,
    [fast-preview-rendering.md §1](fast-preview-rendering.md)).
  - Every drag tick `cache_put`s the output of every step above the dragged tool. With
    Tone at the bottom of 8 tools, that is about 7 entries per tick, none of which is read
    again: their keys include the dragged tool's changing parameters.
  - Zoomed at 6.5 MP, each entry is about 52 MB (`Rgba16Float`, 8 B/px). One put evicts the
    dragged tool's input, and the next tick re-runs everything below.
  - At the 800 px fit scale (about 3.4 MB per entry) it mostly survives. That fits the
    measured pain being worst with big stacks and zoom.
- **Change**:
  1. While a gesture is active on tool *k*, mark the cache entry for the input of *k*
     (`keys[k-1]`, or the base if *k* is first) as pinned, i.e. exempt from LRU eviction.
     This is darktable's "important" cache line. Unpin on gesture end.
  2. While the gesture is active, skip `cache_put` for entries at or above *k* (`i ≥ k`).
     They are certain misses.
  3. On release, Final caches normally.

  Both are small changes in `Exec` behind a field on `RenderRequest` or the executor (for
  example `pin_below: Option<ToolId>`). No new "preview-size copy" mechanism is needed: the
  Interactive render *is* that copy, at its scale and region.
- **Gain**: each tick costs only tool *k* and the tools above it, about ⅞ less work for
  Tone at the bottom of 8 when everything costs the same. This compounds with steps 2 and 3:
  shorter Interactive renders mean more ticks shown and less lag.
- **Risks**:
  - A pinned 52 MB zoomed entry on a 64 MB budget leaves almost nothing for everything
    else. With step 2 the entry shrinks (3.7 MP is about 30 MB at √2 steps, and less at the
    Interactive level one step down); still, cap pinning to entries under half the budget.
  - Halos: tools above *k* with neighbourhoods need *k*'s input over a larger region.
    `requirements()` already folds that into the key, so a panning drag simply misses.
    That's correct, but worth a test.
  - Mask analysis inputs (`range_input_cache`) are separate caches and aren't affected.

### Step 5: pace GPU submissions so the UI can get frames in

Do this only if step 0 shows UI stalls on the phone. It's likely needed for Final zoomed
renders even after steps 1–4.

- **Change**: split each big dispatch into horizontal bands of about 0.5–1 MP: same
  pipeline, same bind groups, offset rows. That adds no halo cost, because the whole input
  texture is already there. Between bands, when the measured band time exceeds a few
  milliseconds, wait for the GPU (`device.poll(wait)` on the engine thread) before encoding
  the next band.
- **Effect**: the UI thread's `queue.submit` lands between bands, so its frame waits for at
  most one band, not the whole render. The engine's `stale()` check can also run between
  bands, which turns abandonment into real GPU savings.
- **Gain**: UI frame time is bounded by the band time instead of the render time.
- **Cost**: some lost CPU/GPU overlap. Apple's guidance is "several milliseconds of work"
  per submission; much finer than that loses throughput.
- **Not recommended**: a second wgpu `Device` (§2.7). The copies and the unknown driver
  priority make it worse than banding.

### Expected combined effect on the measured case [inferred, scales with pixels]

| Scenario | Now | After steps 1–4 |
| --- | --- | --- |
| Zoomed Final after an edit | coarse pass + 6.5 MP sharp pass, 4.75 s for the sharp pass alone | one ≈ 3.7 MP pass, ≈ 2.7 s (√2 levels); ≈ 1.7 s with exact scale |
| Continuous zoomed drag, Tone under 7 tools | no render completes | one Interactive render per (render time), each running 8 tools on ≈ 1–2 MP |
| Continuous fit drag, big stack | renders abandoned in the tools above Tone | ≥ 1 frame per Interactive render, each re-running only Tone and above |
| UI frame during a long render (phone) | blocked for most of the render [inferred] | ≤ one band of a few ms (step 5) |

---

## 5. What changes about the planned fixes (a)–(d)

- **(a)** is confirmed by darktable, which renders at exactly the displayed scale. Prefer
  the minimal version first: √2 spacing between pyramid levels. Add the rule that
  Interactive may render one level *below* the displayed scale while Final stays at or above
  it. That makes the zoomed drag case cheap without a separate coarse pass.
- **(b)** is confirmed. Prism already has the low-res underlay every other editor uses (fit
  layer plus older tiles). With the Interactive tier rendering below the displayed scale
  during drags, the coarse pass has no remaining job.
- **(c)** is confirmed by RawTherapee (pure latest-wins) and darktable (hybrid). Adjust it in
  two ways:
  - Keep abandonment for Final, Quick and margin work.
  - Pair it with an adaptive Interactive scale (a time budget), or latest-wins only turns
    "no frames" into "laggy frames".

  Also measure step 0's submission gap first: if the GPU work is already queued when
  `stale()` fires, today's abandonment isn't saving what it appears to.
- **(d)** should not add a new cached "preview-size copy of what's below". The step cache
  already is that copy. Make it survive: pin the dragged tool's input, and stop caching
  outputs above the dragged tool during the gesture. The real problem is LRU thrash under the
  64 MB budget, mostly when zoomed. Fix (a) shrinks the entries, so do (a) before (d) and
  re-measure.
- **New (e)**: band-split and pace GPU dispatches (step 5). No (a)–(d) fix addresses UI
  stalls from long GPU jobs on the shared queue. It needs phone measurements before it's
  built.

---

## Sources

- darktable `master` @ 71da58b:
  [src/develop/develop.c](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/develop.c),
  [src/develop/pixelpipe_hb.c](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/pixelpipe_hb.c),
  [src/develop/pixelpipe_hb.h](https://github.com/darktable-org/darktable/blob/71da58bafcb96a4309f6d40055c706daf8af0560/src/develop/pixelpipe_hb.h);
  user manual: [memory & performance tuning](https://docs.darktable.org/usermanual/5.6/en/special-topics/mem-performance/),
  [the pixelpipe & module order](https://docs.darktable.org/usermanual/stable/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/)
- RawTherapee `dev`: [rtengine/improccoordinator.cc](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/improccoordinator.cc),
  [rtengine/dcrop.cc](https://github.com/Beep6581/RawTherapee/blob/dev/rtengine/dcrop.cc),
  [rtgui/crophandler.cc](https://github.com/Beep6581/RawTherapee/blob/dev/rtgui/crophandler.cc),
  [rtgui/cropwindow.cc](https://github.com/Beep6581/RawTherapee/blob/dev/rtgui/cropwindow.cc)
- Adobe: [Lightroom Classic GPU FAQ (archived)](http://web.archive.org/web/20260311053532/https://helpx.adobe.com/lightroom-classic/kb/lightroom-gpu-faq.html),
  [Camera Raw GPU FAQ (archived)](http://web.archive.org/web/20260503145208/https://helpx.adobe.com/camera-raw/kb/acr-gpu-faq.html),
  [Smart Previews (archived)](https://web.archive.org/web/20231130040713/https://helpx.adobe.com/lightroom-classic/help/lightroom-smart-previews.html),
  [US 8,885,208](https://patents.google.com/patent/US8885208)
- Google research: [Bilateral Guided Upsampling](https://research.google/pubs/bilateral-guided-upsampling/),
  [HDRNet, arXiv 1707.02880](https://arxiv.org/abs/1707.02880)
- Darkroom: [Darkroom 7 render engine](https://darkroom.co/blog/2025-12-09-render-engine)
- GPU scheduling: [Linux kernel, MSM (Adreno) preemption](https://www.kernel.org/doc/Documentation/gpu/msm-preemption.rst),
  [Arm, compute post-processing in Vulkan on Mali](https://developer.arm.com/community/arm-community-blogs/b/mobile-graphics-and-gaming-blog/posts/using-compute-post-processing-in-vulkan-on-mali),
  [MJP, Breaking Down Barriers part 4: GPU preemption](https://therealmjp.github.io/posts/breaking-down-barriers-part-4-gpu-preemption),
  [WebKit bug 311598 (Apple engineer on submission size)](https://bugs.webkit.org/show_bug.cgi?id=311598)
- Earlier Prism notes: [fast-preview-rendering.md](fast-preview-rendering.md),
  [zoom-and-geometry-feedback.md](zoom-and-geometry-feedback.md),
  [crop-zoom-render-path.md](crop-zoom-render-path.md)
