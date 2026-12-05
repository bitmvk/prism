# Code analysis B: crop-view zoom and slider rendering (main @ d2f18c5)

Read-only. Paths are relative to the repo root; `ed/` = `crates/prism-editor/src/`,
`core/` = `crates/prism-core/src/`, `tools/` = `crates/prism-tools/`.
No renders or benchmarks were run: the orchestrator stopped them because the mechanism is being replaced. Every claim below comes from reading the code.

---

## 0. TL;DR

- **Most likely cause of the stale full view and the "stuck" UI:** a generation bump that
  cancels the only in-flight fit render while `fit_preview_rev` already says the fit layer is
  current. Nothing requests another fit render after that. The cause is a three-way
  interaction:
  1. The render dedup marks the fit layer current before its render has landed
     (`ed/render.rs:780-799`, `self.fit_preview_rev = self.edit_rev`).
  2. `finish_unzoom` then trusts that flag. It skips rendering and **bumps the generation**,
     which silently drops the in-flight render (`ed/stage.rs:712-719`).
  3. `schedule_zoom_tiles` also bumps the generation without re-requesting the fit
     (`ed/stage.rs:589`). It is called by `frame_box` on every crop-view re-framing
     animation (`ed/crop_frame.rs:100-102`).

  `poll` drops the stale answer (`ed/render.rs:1904`). The old fit pixels stay on screen, for
  example from before Constrain refit Scale. `base_crop_view` / `base_rec` keep their old
  values too. That mismatch hides the crop handles (`ed/stage.rs:1321`, `tool_canvas`
  returns `None` when `base_crop_view != crop_view`) and turns off framing
  (`ed/crop_frame.rs:127`). That is a plausible "stuck" crop view. Any new edit, or a
  re-render on resume, clears it.
- **The view-point shift** is most likely a content change, not a tile-placement error.
  Constrain refits `geometry.scale` on every crop change (`tools/src/lib.rs:1406-1413`), and
  the crop view keeps that scale (`geometry_uncropped` only resets rect and aspect,
  `tools/src/lib.rs:1422-1435`). So the uncropped photo grows or shrinks about the *frame*
  centre with every pinch tick. Meanwhile the screen shows the pre-gesture fit layer or
  coarse tiles under a live GPU transform. When the sharp target-level tiles land
  (`CROP_SETTLE_SECS` = 0.35 s after the touch, `ed/stage.rs:29`), the content jumps to the
  refit scale.
- **Sliders:** an Interactive tier already exists (800 px while dragging, Final 1600 px on
  release; `ed/render.rs:12,1287-1291`, `ed/widgets.rs:613`). Every tick still runs the
  whole stack from the geometry point up. That includes Constrain's `fit_scale` solve and
  the Guided solve on the UI thread, plus a GPU render, an 8-bit readback, a CPU copy into
  Rune `Pixels`, and an atlas upload. The guides and crop box are drawn from the live params
  every tick, so they lead the image by at least one render.

---

## 1. Render paths

### 1.1 Fit (main editor and crop view not zoomed)

| Item | Value / where |
|---|---|
| Preview size | `PREVIEW_LONG_EDGE` = 1600 px long edge (`ed/render.rs:7`) |
| Tiers | `Quality::{Quick, Interactive, Final}` (`ed/render.rs:47-51`). Final = 1600, Interactive = 800 (`:12`), Quick = 400 (`:15`). All three use `.develop_at(fit_proxy_scale)`, so they share the developed 1600 px proxy and only the stack runs at the smaller size (`ed/render.rs:1286-1295`). |
| Quick-first | When the last Final fit took more than 100 ms (`PROGRESSIVE_THRESHOLD_MS`, `:20`), a Final request renders Quick first (`:848-858`). `poll` then chains the Final with the same generation (`:1961-1970`). |
| Settle | An Interactive frame with no Final after it arms `settle` (250 ms, `:29`). This covers the colour picker (`:2003-2008`, `:2238-2246`). |
| Scheduling | `render_inner` (`:767-868`): dedup (`:780-816`) → `generation += 1` (`:817`) → tile path if zoomed (`:826-840`), otherwise `tile_worker.cancel()` and `request_fit_render` (`:843-867`). |
| Worker | `request_fit_render` (`:539-582`) checks the generation before and after taking `render_lock`, then calls `render_preview_with` (`:1273-1325`). |
| Engine | `Engine::render_pixels_native` (`core/engine.rs:2104-2160`): plan → tiles of at most `max_tile` (2048 on Android, `ed/render.rs:38,1189`) → encode pass into an 8-bit texture → `read_texture_raw` (verbatim u8 readback, `core/gpu.rs:347`) → CPU copy into one `Vec<u8>`. |
| Display | `poll` → `set_preview(w, h, rgba)` (`ed/render.rs:1927`) → Rune `Pixels::set` (CPU frame). Rune copies it into a 1024² atlas page and uploads it as a texture (`rune-image/src/pixels.rs:12-18`). The image is drawn stretched into the fit rect (`ed/stage.rs:1546-1560`). |
| Apply guards | The answer must have the current generation and a `(generation, quality)` above `applied_preview_tag` (`ed/render.rs:1902-1910`). `fit_ahead_of_tiles` drops a fit answer that would advance the fit layer past the tiles shown above it while zoomed (`:1916-1922`). |

### 1.2 Zoomed: pyramid tiles (`ed/tiles.rs`)

- **Pyramid.** `Pyramid::new(frame_px)` (`ed/tiles.rs:184-197`). Level 0 has scale
  `fit_scale = 1600 / long`. Each higher level doubles it, up to 1.0. `level_dims` is
  `round(frame_px * scale)` (`:234-240`). Tiles are 256 px (`:108`).
- **Target level.** The coarsest level whose scale is at least the on-screen density
  (`:223-231`).
- **Develop policy** (`proxy_scale_for`, `:213-219`):
  - Level 0 reuses the 1600 px proxy.
  - Level ≥ 1 uses `proxy_scale = 1.0`, so every tile batch develops the source directly at
    the level's scale. For raws that means a mosaic upload, demosaic and resample over the
    ROI plus its halo.
  - Level 0 is binned while Stage 3 is pending (`ed/render.rs:403`).
- **Scheduling.** `State::schedule_tiles` (`ed/render.rs:342-518`) sends one ROI batch for
  the missing visible tiles. If the last zoomed Final took more than 100 ms, it first sends
  a coarse batch at `level - 1` (`:451-471`). It then sends margin-ring strips for Final
  (`:479-506`). In an unsettled crop view (`crop_settle` set) it renders `target - 1` only,
  marked as a coarse pass, with no ring (`:366-371`).
- **Batch render.** `render_tile_batch` (`ed/tiles.rs:1051-1180`):
  - `ROI = px / (source_long * scale)` in frame units (`:1068-1074`).
  - `render_pixels_native`, then a size check (`:1088-1094`).
  - The buffer is sliced on the CPU into 256 px tiles. Each tile has `uv = px / level_dims`
    (`:263-274`).
- **Commit.** `poll` stages the tiles. It commits them only when the whole visible set for
  `(ns, crop_view, frame_px, level, edit_rev)` is ready (`ed/render.rs:1794-1832`).
- **Draw** (`photo_stage`, `ed/stage.rs:1393-1528`):
  - The fit preview is always drawn underneath, stretched to the zoomed image rect
    (`:1400-1408`).
  - The tiles go on top at `ix + uv * iw` (`:1490-1503`).
  - The view picks `best_uniform_edited_level`: the highest `(edit_rev, level)` in
    `0..=target` whose visible set is complete and has `rev >= fit_preview_rev`
    (`ed/render.rs:271-318`).
  - If no level qualifies, it shows only tiles whose rev equals `fit_preview_rev`
    (`ed/stage.rs:1511-1527`).
- **Zoom transform.** During a gesture or animation, the layout stays baked and a live GPU
  scale and offset move the layer group (`ed/stage.rs:503-516`, `:1290-1298`). The layout is
  re-baked once no gesture is live.
- **Background fit refresh.** After a zoomed Final tile commit, `refresh_fit_in_background`
  (`ed/render.rs:523-536`, triggered at `:1855-1883`) re-renders the fit layer at the same
  rev. This happens only if `!rendered.is_pending()` at that moment.

### 1.3 Crop view (`ed/crop_frame.rs`, `crop_view` at `ed/stage.rs:727-741`)

- **What it shows.** `preview_record()` is the record with the open geometry instance
  replaced by `geometry_uncropped(params)` (`ed/render.rs:1073-1087`). That is: rect =
  default (full), aspect = Free, and **every transform kept, including Constrain's
  `geometry.scale`** (`tools/src/lib.rs:1422-1435`). The image is the uncropped,
  transformed photo. The crop box is an overlay drawn from the live params.
- **Framing.** `keep_framed` / `frame_box` zooms so the crop box fills the stage
  (`ed/crop_frame.rs:73-137`). An animated re-frame calls `schedule_zoom_tiles(Final)` when
  the target is zoomed (`:100-102`). When it animates to fit, `poll` calls `finish_unzoom` at
  the end of the animation (`ed/render.rs:1515-1520`).
- **Pinch** (`ed/crop_frame.rs:212-256`). Each tick is a crop-rect edit through
  `set_param_value(..., Interactive)` (`:245-247`). That runs Constrain's refit and then
  `s.edit`, which renders. The view follows live via `follow()` (`:142-157`). `follow`
  calls `begin_zoom_gesture`, which cancels tile work (`ed/stage.rs:568-574`). On `Ended`:
  1. a Final write;
  2. `frame_box` without animation;
  3. `schedule_zoom_tiles(Final)`, or `finish_unzoom` if the result is at fit
     (`ed/crop_frame.rs:260-268`).
- **`crop_settle`** (`ed/stage.rs:519-540`). Touches set it to INFINITY and drop tile work.
  The touch end sets `clock + 0.35 s`. Any edit while zoomed re-arms it
  (`ed/state.rs:799-804`). `poll` clears it only when no gesture, zoom gesture or animation
  is live (`ed/render.rs:1681-1695`). Until then, tiles render one level coarser.

### 1.4 Caches

| Cache | Key | Where |
|---|---|---|
| Engine prefix cache (64 MB on Android) | hash of every entry below the step + region | `core/exec.rs` (prefix logic), budget `ed/render.rs:1195` |
| Base / proxy | proxy per source slot `(id, binned)`, built tile by tile, Rgba16Float, at the next √2 step at or above `proxy_scale` | `core/exec.rs:2360-2410`, docs `core/engine.rs:78-99` |
| Upload LRU (48 MB on Android) | `(source id, hash(content, size, region))` | `core/exec.rs:2135-2170`, `ed/render.rs:1196` |
| App tile cache (64 MB RGBA8 on Android) | `TileSlot{ns, crop_view, frame_px, level, tx, ty}`, one rev per slot, plus staging | `ed/tiles.rs:108-176, 368-700` |
| Fit layer | `preview` + `base_frame_px`, `base_crop_view`, `base_rec`, `fit_preview_rev`, `applied_preview_tag` | `ed/render.rs:1923-1957` |
| Dedup | `last_preview_render (gen, rec, crop_view, binned, quality)`, `last_tile_render` | `ed/render.rs:85-87, 780-816` |
| Original hold | `original_fit` (fit), `Original` tile namespace (zoomed) | `ed/render.rs:72-80, 894-961` |

### 1.5 Status of the gaps in `docs/research/fast-preview-rendering.md`

| Gap | Status today |
|---|---|
| 1. One scale, always full work | **Closed.** Quick / Interactive / Final (`ed/render.rs:7-51`). |
| 2. Raw pipeline at full res for previews | **Mostly closed** for fit: proxy `develop_at` and Stage-2 binned source (`core/engine.rs:78-104, 998-1042`). **Open for zoomed level ≥ 1**, which develops at `proxy_scale = 1.0` per batch (`ed/tiles.rs:213-219`). |
| 3. f32 readback and CPU u8 pass | **Closed.** `render_pixels_native` reads back u8 verbatim (`core/engine.rs:2104-2148`, `core/gpu.rs:347`). |
| 4. Working format f32 | **Open.** `WORKING = Rgba32Float` (`core/wgsl/mod.rs:14`). The proxy itself is Rgba16Float. |
| 5. `done` flag ignored | **Closed.** Drags write Interactive and the release writes Final (`ed/widgets.rs:613-640`). |
| 6. Identity tools execute | **Closed.** `is_identity` skips them (`core/exec.rs:773, 802, 910-962`). |
| 7. App never uses ROI | **Closed.** Pyramid tiles. |
| 9. Zero-copy display | **Open.** Still readback → `Vec<u8>` → Rune `Pixels` → atlas copy → upload. |

A newer cost the doc doesn't list: a mosaic upload builds a `Vec<[f32;4]>` (16 B/px) on the
CPU, then packs it to R32F (`core/exec.rs:2147-2158`, `core/gpu.rs:211-213`). For the
12.4 MP DNG that is about 199 MB + 50 MB of transient CPU memory per full-source upload.

---

## 2. Where geometry sits, and what sits above it

- **Insertion rule.** `Engine::insert_index` (`core/engine.rs:762-800`) inserts a new tool
  after the last entry whose placement is ≤ its own, then applies advisories. Masked
  entries count as Middle.
- **Late tools:** `builtin.geometry`, `vignette`, `grain`, `sharpen`, `gradient_map`
  (`tools/tools/*/tool.toml`). Geometry is Late, so it sits above Basic, curves, colour and
  masks.
- **Vignette** declares `after = "builtin.geometry"` (`tools/tools/vignette/tool.toml:9`).
  It reads `ctx.frame` / `ctx.pos` (`vignette/shader.wgsl:4-6`), so it depends on the
  output frame.
- **Grain** reads `ctx.pos` in source-pixel cells (`grain/shader.wgsl:5`). It is
  screen-locked noise.
- **Sharpen** has a halo (`sharpen/tool.toml:10`) and depends on the neighbourhood and
  resolution.
- **Gradient map** is pointwise.
- Among Late tools, order is add order plus advisories. Grain, sharpen or gradient map can
  end up either side of geometry.

---

## 3. One geometry slider tick, end to end

Step 1 runs on the UI thread; steps 3 and 4 run on a worker.

1. **Event.** Rune drag `Move` → `snap_slider` → `set_param(..., Interactive)`
   (`ed/widgets.rs:599-614`) → `write_param` (`ed/params.rs:149-261`):
   - `tool_ctx_cached` (the plan is cached per stack below the tool, `ed/tool_panel.rs:1396-1420`);
   - `apply_param` runs geometry `on_change`. That covers Constrain `fit_scale` and the
     Guided re-solve when guides or distortion changed (`tools/src/lib.rs:1294-1415`);
   - `geometry_follow_ups`;
   - `s.edit(Interactive)` (`ed/state.rs:789-807`): history, `edit_rev += 1`, `render`.
2. **Schedule.** `render_inner`: dedup, then `generation += 1`.
   - At fit, `request_fit_render(Interactive)` on the `rendered` slot.
   - Zoomed, `eng.render_size` runs **on the UI thread** (a plan) (`ed/render.rs:830`),
     followed by `schedule_tiles`.
3. **Worker.**
   - Staleness check, then wait on `render_lock`, then a second check
     (`ed/render.rs:556-568`). Ticks that arrive during a render are coalesced: queued
     jobs see a newer generation and skip.
   - `render_pixels_native` at 800 px from the cached proxy. The prefix cache hits below
     geometry. Geometry (one resample) and everything above it run, followed by the encode
     pass.
4. **Readback.** u8 copy into a `Vec<u8>` (`core/engine.rs:2128-2146`).
5. **Display.** `poll` checks generation and quality, calls `set_preview` (Rune CPU frame),
   and Rune uploads it to the atlas on the next frame.
6. **Release.** `Up` → `set_param(Final)` → a Final 1600 px render, Quick first if fits are
   slow.

Costs were not measured. `tools/examples/bench_geometry.rs` already measures exactly this
(`set_param`, which runs `on_change`, plus an 800 px render from the proxy, fit vs. crop view),
if numbers are ever needed. Per landed frame the cost is one render plus one readback and copy.
Coalescing means the image updates at about 1/render-time Hz, not at the touch rate.

### Why the guides move faster than the image

The overlays draw from the live record on every view rebuild, while the image comes only
from the last finished render:

- Guided draws from `inst.params`, or the drag snapshot (`ed/guided.rs:549-554`).
- The crop box and handles come from `on_canvas(inst, ...)` (`ed/stage.rs:1331-1339`).
- The image changes only when `poll` applies a finished render (`ed/render.rs:1927`) or
  commits tiles (`:1820-1832`).

The overlay therefore leads by queue time plus render time plus one frame. In the crop
view, `follow()` also moves the view live while the content under it is still the old
render.

---

## 4. Symptom 1: root-cause hypotheses

### 4a. View point shifts when the sharp render lands

Ranked:

1. **Content really changes; the sharp tiles show it late.**
   - Each pinch or handle tick changes `crop.rect`. Constrain refits `geometry.scale`
     (`tools/src/lib.rs:1406-1413`), and the crop view renders with that scale
     (`tools/src/lib.rs:1422-1435`). The uncropped photo scales about the frame centre, so
     content under an off-centre box moves.
   - During the gesture, the screen shows the pre-gesture fit layer and tiles under the
     live transform. Tile work is cancelled on every touch (`ed/stage.rs:525-531,
     568-574`). Coarse tiles may or may not land.
   - Sharp target-level tiles wait for `crop_settle` (0.35 s) and then replace everything
     at once.
   - With Guided geometry the refit is larger (keystone), so the jump is more visible.
2. **Coarse/fit layer from an older rev underneath.** The fallback branch draws tiles
   filtered by `fit_preview_rev` (`ed/stage.rs:1511-1527`). The upscaled fit layer is
   whatever rev last landed. The fit-layer refresh is skipped when a fit render is pending
   (`ed/render.rs:1877-1883`). When the target set finally commits, the switch from an old
   rev to the new rev reads as a shift.
3. **Placement math** (tile `uv = px / round(frame_px * s)` vs. fit pixels stretched to
   the frame rect). By construction this is consistent up to about one level pixel:
   - `out_region` rounds the ROI origin exactly as the tiles assume
     (`core/engine.rs:1890-1904`).
   - `Frame::px` rounds per axis (`core/exec.rs:44-47`).

   Not measured.
4. **Different develop paths per level.** Level 0 samples the 1600 px proxy; level ≥ 1
   develops at the level scale directly (`ed/tiles.rs:213-219`). With binning
   (`ed/render.rs:403`), level 0 uses the binned source. These should differ in sharpness
   only. Not measured.

### 4b. Stale full image after zooming out

The chain:

1. **The dedup claims success early.** When the fit isn't zoomed and an identical render is
   in flight, `render_inner` sets `fit_preview_rev = edit_rev` and returns
   (`ed/render.rs:794-798`). `poll` also uses
   `fit_preview_rev = max(fit_preview_rev, p.edit_rev)` (`:1938`).
2. **Something bumps the generation without re-requesting the fit:**
   - `finish_unzoom` else-branch, when `fit_preview_rev == edit_rev`: bumps the generation
     and clears busy, and **no render** follows (`ed/stage.rs:712-719`);
   - `schedule_zoom_tiles`: bumps the generation and schedules tiles only
     (`ed/stage.rs:578-596`). It is reached from `frame_box` animate, `frame_after_pinch`,
     double tap and wheel;
   - `refresh_fit_in_background`, or any `render_inner` tile path (`ed/render.rs:817`).
3. **The in-flight fit answer is dropped** (`p.generation != current_gen`,
   `ed/render.rs:1904`). It may also be skipped before rendering (`:560-568`).
4. **Zooming out never re-renders.** `finish_unzoom` sees `fit_preview_rev == edit_rev`.
   `animate_reset_zoom` checks the same (`ed/stage.rs:650`).

**Concrete sequence**, guided geometry with Constrain in the crop view:

- A handle release or pinch end at fit writes Final. A fit render is requested at gen G,
  possibly Quick first.
- A dedup in the same burst marks `fit_preview_rev = R`. Candidates:
  - `finish_unzoom` → `render` from `frame_after_pinch` (`ed/crop_frame.rs:265`);
  - the gesture-end write repeated.
- Before G lands, `keep_framed` animates to frame the smaller box
  (`ed/render.rs:1676`, `ed/crop_frame.rs:89-102`). `schedule_zoom_tiles` makes gen G+1,
  which kills G.
- The tiles at R take over while zoomed, so it looks fine.
- On zoom out, the fit layer is still the image from before R: before the refit, so
  "without the constrained crop" scale. `fit_preview_rev` says R, so nothing renders.

The `fit_ahead_of_tiles` guard (`ed/render.rs:1916-1922`) makes this worse. A fit answer
landing while zoomed over older tiles is discarded without clearing the earlier dedup claim.

**Why the uncropped view can lack Constrain:** the fit layer shown is the last one that
*landed*, from an earlier rev. Constrain's scale is applied in the crop view's record, so a
fresh render would include it.

### 4c. UI stuck

Ranked:

1. **Stale `base_crop_view` / `base_rec` after the dropped fit.**
   - `tool_canvas` returns `None` while `s.base_crop_view != crop_view(s)`
     (`ed/stage.rs:1321`), so no handles or crop gestures appear.
   - `keep_framed` bails (`ed/crop_frame.rs:127`).
   - `show_rough_crop` sets `base_crop_view = None` and `base_rec = None`
     (`ed/render.rs:757-760`).
   - Nothing requests a fresh render until the next edit. The `poll` crop-view check
     (`ed/render.rs:1645`) compares against `shown_crop_view`, which was already updated
     at request time (`:772`).

   The view looks frozen with stale pixels and no handles.
2. **A gesture flag that never clears:**
   - `zoom_gesture_active` (set by `follow()`). If it stays set, the layout is never
     re-baked (`ed/stage.rs:1295-1298`), `keep_framed` bails, and sharp tiles are blocked
     (`ed/render.rs:1702-1707`). Paths that clear it: pinch `Ended`
     (`ed/crop_frame.rs:248-249`) and canvas `Up` (`ed/widgets/canvas.rs:367-371`). The
     canvas `Up` early returns at `:344-361` skip that line.
   - `canvas_drag` left `Some`. Then `gesture_live` stays true (`ed/history.rs:161-169`),
     `crop_settle` never clears (`ed/render.rs:1684-1690`), and `keep_framed` bails.
   - Worth an instrumented build: log these three flags and `crop_settle` on the stuck
     screen.
3. **Not a lock.** The UI thread never takes `render_lock`; only workers do
   (`ed/tiles.rs:986`, `ed/render.rs:564`). A long tile batch at level ≥ 1 does delay every
   other render behind it, which looks like lag, not a freeze.

### 4d. Why backgrounding fixes it

- **No resume-driven re-render in the app.** A resume only re-checks originals
  (`ed/library_ui.rs:2374-2379`).
- **Likely: Rune's surface/view recreation on resume.**
  - Re-baking the zoom layout and stage size re-runs `keep_framed` and `poll`'s zoom
    refresh (`ed/render.rs:1676, 1702-1720`).
  - Recreating the GPU surface re-uploads every `Pixels`.
  - A Rune pointer cancel on pause can end the stuck gesture (hypothesis 4c.2).
- **If the GPU device is lost in the background:** `engine_lost` drops the photo, makes a
  new engine and toasts "GPU reset — reopen the photo" (`ed/render.rs:1096-1128`).
  Reopening then renders everything fresh. Whether the owner saw that toast tells the two
  paths apart.

### 4e. The DNG crash (3056×4064, rotated, no embedded preview)

- **No Stage 1.** With no embedded preview, Stage 2 binned is used. The long edge is 4064
  ≥ 3200, so `should_use_binned_stage` is true (`ed/render.rs:1401-1419`). Level 0 tiles
  are binned until Stage 3 lands (`ed/render.rs:403`, `:591-640`).
- **Memory spikes.** Each spike is a CPU `Vec<[f32;4]>` of about 16 B/px over the source
  region, plus the R32F pack (`core/exec.rs:2147-2158`, `core/gpu.rs:211-213`):
  - every Stage-3 proxy build and every level ≥ 1 batch;
  - a full-source upload is about 250 MB transient on the CPU for this file, on top of the
    64 MB engine cache, 48 MB of uploads, 64 MB of app tiles and 64 MB of Rune atlas.
  - Strong perspective or Guided geometry enlarges the input region a zoomed ROI needs
    (backward pass), so max-level batches touch most of the source.
  - That plausibly gets the process killed by Android's low-memory killer or a native
    allocation abort, which would not show up as a Rust panic.
- **A real panic** would come back as a toast through `guard` (`ed/render.rs:1150-1160`).
  A *crash* therefore points to native memory or the GPU driver.
- **Check:** `adb logcat` for `lowmemorykiller` / `DeviceLost`.

---

## 5. What would need to change

### (a) Geometry as a display-time warp while dragging

- **The split.** Render and cache the record *with the dragged geometry instance at
  identity* once, at fit, as the "pre-geometry" texture. While dragging, draw that texture
  through the instance's forward or inverse map on the GPU at display time. That gives zero
  stack work per tick. On release, run the real Final.
- **Engine.** Expose the geometry tool's mapping as data, either an inverse-map closure or
  a 3×3 homography + lens/rotate params for the display shader.
  - The resample is already fused: consecutive Geometry tools compose into one resample.
    That path needs a public "evaluate map at uv" entry point.
  - Constrain's scale and the Guided solve are cheap CPU calls (`on_change`), so the warp
    params are available per tick on the UI thread.
- **Display.** Rune `Pixels` draws axis-aligned rects only. A warp needs one of:
  - Rune mesh/UV support or a custom-shader element;
  - a Prism-owned GPU-presented surface (see (c));
  - a CPU warp at 800 px, which costs about as much as the GPU render.
- **Stack above geometry.**
  - **Vignette (always above, frame-relative):** a pre-geometry texture warped at display
    time keeps vignette in the wrong place. Bake the cache *without* the tools above
    geometry and accept they're missing or approximate while dragging. Or apply the cheap
    pointwise ones (gradient map, vignette with `ctx.frame` / `ctx.pos` in output coords)
    in the display shader after the warp.
  - **Grain:** a cell pattern in source pixels; warping it stretches the noise. Drop it
    during the drag.
  - **Sharpen:** neighbourhood-based; warping a sharpened texture is close enough for a
    drag.
  - **Masks:** they sit below geometry and get warped with the image, which is correct.
  - **Placement:** the split point is the dragged geometry instance. Everything below is
    cached as now (prefix cache).
- **Crop view.** The crop box changes only `crop.rect` + Constrain scale; in the crop view
  the uncropped warp is the whole effect. A crop-rect drag becomes "same texture, new
  scale param", with no render at all until release. That also removes the 4a content
  jump.

### (b) Proxy / low-res interactive tier for all sliders, final on release

- **Mostly exists:** Interactive at 800 px from the 1600 px proxy, Final on release.
- **Missing:**
  1. A scale below 800 for heavy stacks, made adaptive from the measured Interactive time.
     That is the same mechanism as Quick (`ed/render.rs:845-858`), applied to Interactive.
  2. Zoomed level ≥ 1 tiles: a per-level proxy, since today every batch develops at
     `proxy_scale` 1.0 (`ed/tiles.rs:213-219`). Develop the level from a cached
     `develop_at(level_scale)` proxy region, or render Interactive tiles at level − 1 for
     all zoomed sliders, not just the crop view.
  3. A darktable-style cut-down pipe that skips expensive tools (sharpen, large-halo
     filters) during the drag.
  4. Keep the dedup/generation bookkeeping honest. After a §4b fix, any tier change must
     keep `fit_preview_rev` tied to a landed frame, not a requested one.

### (c) Present GPU textures directly

- **Engine.** It can already encode into an app-provided target (`render(rec, req, into)`
  with a scissor per tile; see research doc §1). The 8-bit tile texture exists. Today it is
  read back (`core/engine.rs:2120-2140`).
- **Rune.** It has no Android shared-texture input. `NativeSurface` takes CPU byte frames
  on Android (research doc T9).
- **Options:**
  1. Run Prism's wgpu device as Rune's own device and add a Rune element that samples an
     external `wgpu::Texture`. Single device: no cross-device sharing. Prism currently
     makes its own headless device (`ed/render.rs:1175-1177`).
  2. An `AHardwareBuffer` path in Rune.
- **What it would remove:** per landed frame, readback + `Vec` copy + `Pixels` atlas copy +
  re-upload. For tiles it removes per-tile CPU slicing (`ed/tiles.rs:1129-1160`).
- **What it would enable:** (a)'s display-time warp as a shader over a texture already on
  the GPU.

---

## 6. Suggested fixes for the §4 bugs (small, independent of a–c)

1. **Claim only what landed.** The dedup at `ed/render.rs:794-798` should *not* set
   `fit_preview_rev`. Track a `fit_requested_rev` instead.
2. **Never drop the only fit render.** `finish_unzoom` (`ed/stage.rs:712-719`) and
   `schedule_zoom_tiles` (`ed/stage.rs:589`) should not bump the generation while a fit
   render for the current rev is in flight. If they must, they should re-request it.
   Simplest: on unzoom, `if fit layer rev != edit_rev || render pending for older gen →
   render(Final)`.
3. **Re-render on a base mismatch.** In `poll`, if `has_preview && !rendered.is_pending()
   && base_crop_view != crop_view(s)` (or `base_rec != preview_record()` at fit), request a
   Final. This self-heals any lost render, and the 4c handles return.
4. **A test:** crop view, Constrain + vertical keystone. Handle release at fit, then a
   zoom-in framing animation before the fit answer, then zoom out. Assert the fit layer's
   `base_rec` equals `preview_record()`.

