# Plan: the screen moves the photo, renders only change its content

Status: in progress on branch `display-warp` (2026-12-06). Vivek picked B, the whole plan
below. Done: the crop-view commit model (below), the first-step bug fixes and step 1
(photos drawn from GPU textures) step 2 (placed layers), step 3 (geometry drags don't render) and step 4 (landed frames,
fade-in, stale renders abandoned). Next: checks on the phone.
Background:
- [zoom-and-geometry-feedback.md](../research/zoom-and-geometry-feedback.md) covers how
  darktable, vkdt, RawTherapee, Adobe's patent and others handle this.
- [crop-zoom-render-path.md](../research/crop-zoom-render-path.md) is Prism's current render
  path, with root causes, read at d2f18c5.

## Problems this solves

1. **Crop view zoom.**
   - The view shifts when the sharp render lands.
   - Zooming back out shows a stale image, e.g. without the constrained crop.
   - The crop view can get stuck until the app is backgrounded.
2. **Geometry and zoom lag.** Every geometry slider tick runs a render job before the
   photo can change:
   - queue the job;
   - render geometry and every tool above it;
   - encode, read back to the CPU and copy;
   - upload to Rune.

   So the guides and crop box, which are drawn from live params, run ahead of the photo.

## The mechanism

Rune draws an image Prism already holds on the GPU, through the current geometry and zoom,
every frame. A render is needed only when the photo's content changes, never because it
moved.

1. **Present GPU textures directly.** No readback, CPU copy or re-upload.
   - Either Prism renders with Rune's wgpu device and a Rune element samples an external
     texture, or Rune gains an Android `AHardwareBuffer` path.
   - Every remaining render gets cheaper, and this is the base for 2 and 3.
2. **Every displayed layer is tagged with its placement:**
   - the region of the source it covers;
   - the geometry it was rendered with;
   - the record revision.

   Each frame the display shader maps it through the current geometry and zoom (a 3×3
   matrix; a mesh for lens distortion). A stale layer can be stale in content, never in
   position. A coarse whole-photo layer always sits underneath, and sharp tiles are
   requested only where coverage is missing (darktable's model).
3. **Geometry drags don't render.** This covers rotate, X/Y offset, scale, perspective,
   crop and pinch zoom.
   - At drag start, take the **post-stack image rendered with the dragged geometry instance
     at identity**.
   - Warp it at display time every frame, using the same matrix the guides and crop box
     use.
   - **Tools above geometry (vignette, grain, sharpen, or whatever the user stacked
     there): option 2, decided by Vivek.** They are in that image and ride along with
     the warp. During the drag the vignette turns with the photo instead of staying centred
     on the frame, and grain is slightly resampled.
   - One Final render on release corrects them. Nothing blinks.
   - This is a general rule for any tool above the dragged geometry instance, not a list
     of named tools.
4. **Other sliders keep rendering while dragging.**
   - They use the Interactive proxy tier, resuming from the cached prefix below the edited
     tool, as today.
   - A render that is already stale is abandoned between stack entries.
   - One Final render runs on release.
5. **A frame counts as current only once it has landed.** Tiles of the Final render fade
   in over the coarse layer, in the same place.

## First step: the bug fixes for the stuck/stale crop zoom

These stand on their own and can ship before the mechanism; see §6 of
`crop-zoom-render-path.md`.
- The fit layer is marked current only when its render lands (`fit_requested_rev`
  vs `fit_preview_rev`).
- `finish_unzoom` and `schedule_zoom_tiles` never drop the only fit render without
  re-requesting it.
- `poll` re-requests a Final when the shown base doesn't match the current crop view or
  record.
- A regression test: crop view, Constrain plus keystone, release, zoom-in framing before
  the fit lands, then zoom out.

## Decided: crop-view gestures commit on release (darktable's darkroom model)

While Crop & Rotate is open, a handle drag, crop move or pinch moves only a draft box
(`State::crop_draft`) and the view. Nothing renders, and the photo under the box holds still.
The edit takes the box once, when the gesture ends, as one undo step, and Constrain refits
Scale then. This is darktable's GUI-owned box (`crop.c`), committed on release instead of on
focus-out. The sliders (Straighten, Rotate 90°, the Geometry tab) still edit on every tick
until step 3 warps them.

## Step 1: photos drawn from GPU textures (done, no Rune changes)

Decided: Rune and Prism share one wgpu device (2026-12-06).

Rune at 33cf66c already has what this needs, so Rune is not patched:
- `App::compositor` (`rune::compose::Compositor`) draws every frame and hands the app
  Rune's wgpu instance, adapter, device and queue (`Frame`), with a `DeviceKey` that
  changes when the device does and `release_gpu` on device loss.
- `El::effect(mark)` slots: `Renderer::draw_with` calls the app back at each slot, in
  painter order, with the slot's rect, clip and pass format. Rune applies the slot's
  transforms (`live_scale`, `live_offset`), fades and isolated layers.

How Prism uses it (`ed/gpu_image.rs`):
- `PhotoCompositor` (attached by `prism_editor::app()`, which returns a ready `rune::App`)
  hands the device to `State::gpu_arrived` on
  the first frame and on a device change. The engine is built on it (`GpuContext::shared`
  keeps Rune's error and device-lost callbacks). Android still needs Vulkan; GLES gets the
  "Vulkan required" error. Tests draw no frames and keep their own device.
- `GpuImage` is a display texture (`Engine::render_texture`, RGBA8 display-encoded) plus
  its effect mark. The fit preview, the held original and every pyramid tile are
  `GpuImage`s, and the stage paints them with `paint`/`paint_fit` on the same elements as
  before. A tile batch renders one texture and splits it with GPU copies; the crop seed
  is a GPU copy too. CPU sources (embedded JPEGs) are uploaded once.
- The compositor paints each shown image in its slot, writing encoded values where Rune
  blends encoded and decoding to linear where it blends linear.
- CPU readers read back on demand, off the display path: the photo histogram and the
  library thumbnail on leaving the editor.
- Scenes (`--scene photo`) open their photo once the engine arrives. Snap with
  `--settle --at 3`.
- Not moved: mask overlays and the mask preview stay CPU `Pixels` (they don't need
  placement for step 3).

## Step 2: placed layers (done)

Every rendered layer knows the record it is a render of, and is drawn where the current
geometry puts it (`ed/gpu_image.rs`):
- `GpuImage::of(gpu, tex, placed)`: the fit preview and the edited tiles carry their
  record. The held original, the rough crop and uploads have none and draw as laid out.
- `Engine::output_map(from, to)` lines two records of one photo up: it maps a point of
  `to`'s output to `from`'s, through the top-level geometry above what the two share. It
  walks only the `bounds` callbacks, so it is cheap on the UI thread. Other tools may
  differ freely.
- `State::warp_for(placed)` turns that into a `Warp`: a 24×24 grid over the current output
  frame, each point saying where it falls in the layer's frame. It is cached per shown
  record until the record, the crop view or the photo changes, and is `None` when nothing
  moved.
- The compositor draws a warped layer as a mesh over the current frame's rect. The fragment
  shader discards what lies outside the layer's part (a tile's share), so one coarse layer
  and its tiles compose as before. An unwarped layer is the same quad as in step 1.
- `State::preview_aspect` is the current record's output aspect, not the last render's, so
  the stage, guides and crop box take the new shape at once.

The mesh is linear per cell, an approximation of perspective and distortion. A warp is
built only while the geometry differs from a shown render, so the common case draws the
step 1 quad; a slot keeps its mesh's vertex buffer while the warp and its rect stay. The
layout follows the current record only while the fit layer lines up with it; an embedded
JPEG, the rough crop or a render `output_map` can't line up keeps the last render's
aspect. A changed lens correction in the raw block can't be lined up either.

Tiles are found by the fit base's frame size: old tiles stay mounted and draw warped until
new ones land. The rough crop (`show_rough_crop`) is now a special
case of the warp; it can go once step 3 lands.

## Step 3: geometry drags don't render (done)

`State::render_inner`: an Interactive or Quick edit that changes only one top-level geometry
instance's params, compared with the running drag's record or, at its start, with the shown
fit base, is a geometry drag. Its first step renders the preview record with that instance
at its defaults (identity), once, at Final fit quality, and keeps it in
`State::geometry_drag`. Every later step renders nothing: step 2's warp draws that render
where the live params put it, so the photo moves with the guides and crop box. Tools above
the instance ride along (option 2). The release's Final render clears the drag and renders
the edit. While a drag runs, nothing else renders for it either: no zoomed tiles (the base
is not the edit's frame), no background fit refresh, no re-render after the full-quality
proxy lands. A geometry tool the display can't warp (no CPU inverse, as in packages)
renders every step, as before.

The base drops the whole instance to identity, crop included, so a straighten on a tightly
cropped photo draws a magnified fit render of the uncropped photo during the drag (soft;
4× for a 25 % crop). Rendering the base denser for a crop is an option.

A release that sends no Final (a drag back to where it started, a tap) still ends the drag:
once no gesture is live (`history::gesture_live`, or a guide drag), `poll` renders Final.

## Step 4: a frame is current once it lands (done)

- A frame only replaces what is shown when it lands (already so: pixels swap in `poll`,
  tiles by uniform revision).
- Tiles fade in over the fit preview (0.15 s, `PhotoCompositor`) only where it alone
  showed that ground (`CachedTile::fades`). A tile where the pyramid already had one (the
  same slot after an edit while zoomed, another level) swaps in at once, as do the held
  original's, so nothing sharp dips to the fit.
- `Engine::render_texture_unless(rec, req, stale)` asks `stale` before each top-level stack
  entry and stops with `EngineError::Abandoned`. The fit preview, the held original and the
  full-quality proxy upgrade pass their generation checks, so a render an edit superseded
  stops early. Tile batches still run to the end (their worker cancels between batches).

## Phone checks still to do

GPU sharing on the device, background and resume, drag smoothness (geometry sliders, crop
handles, perspective), the fade-in, and the soft base on a tightly cropped photo.

## Open decisions (Vivek)

- Whether a geometry drag's base should render denser on a cropped photo (step 3); none
  otherwise. Decided (Vivek, 2026-12-06): `prism_editor::app::<S>()` returns a
  ready `rune::App` with the compositor attached, so shells just `.run()` it; it registers
  the `photo` snapshot scene itself; tests use the crate-private `app_spec()`.

## Unrelated, still open

The DNG crop crash (`IMG_20261201_154523.dng`) doesn't reproduce on the host, even with
phone GPU limits. It needs a device log (bug report or logcat).
