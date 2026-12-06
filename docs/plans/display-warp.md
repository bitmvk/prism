# Plan: the screen moves the photo, renders only change its content

Status: in progress on branch `display-warp` (2026-12-06). Vivek picked B, the whole plan
below. Done: the crop-view commit model (below) and the first-step bug fixes. Step 1
waits on the Rune API decisions below.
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

## Step 1: Rune API needed (proposal, waiting for Vivek)

Decided: Rune and Prism share one wgpu device (2026-12-06).

What Rune at 33cf66c offers:
- On Android, Linux and Windows Rune draws with wgpu. On macOS it uses its own Metal backend
  unless the app picks `GpuBackend::Wgpu`. Prism already patches `wgpu-hal` and `naga` to
  Rune's copies, so both sides use the same wgpu.
- There is no public way to get Rune's `wgpu::Device` and `Queue`, or to hand Rune one.
- No element samples an app-owned `wgpu::Texture`. `NativeSurface` holds GPU textures only
  inside its own video import paths (Linux dmabuf, Windows D3D11). Apps hand Rune CPU
  frames (`Pixels`, `NativeSurface`).

Rune would need:
1. **The device.** `rune::gpu::shared()` returns `(Device, Queue, Adapter)` once Rune's GPU
   is up, or an `App` builder takes one made by the app. Prism's engine is then built on it
   instead of on its own headless device (`ed/render.rs:1175`).
2. **Drawing the app's pixels.** Two shapes:
   - **A. Texture element:** `el().gpu_texture(&GpuTexture, SurfaceFit)`. `GpuTexture` is
     a shareable handle the app points at a `wgpu::TextureView` (plus a size and a
     generation), and Rune samples it like `pixels`. This covers step 1. For step 3, Prism
     renders the warped layers into that texture each frame, one extra full-screen pass.
   - **B. Paint callback:** `el().gpu_paint(callback)`. Rune calls back during its frame
     with the encoder, the target view and format, the element's rect and clip and the
     device scale, and the app records its own draws. Prism then draws its tagged layers
     straight through the geometry inverse WGSL, with no extra pass. It is a larger API
     surface: the app must respect Rune's pass, blending, clip and target format.
   - Recommendation: A first (small, safe, and enough for steps 1, 2 and 4). Add B only if
     the extra pass shows up on phones.
3. **Ordering.** Prism's render submits on the shared queue before Rune's frame samples
   the texture, so no fences are needed. A texture in use by a frame must not be dropped:
   `GpuTexture` keeps it alive until Rune is done with it.

Open, for Vivek:
- Is Rune ours to change upstream (`anomalyco/rune`), or do we fork it and pin the fork?
- A or B, or A now and B later?
- The exact names (`gpu::shared`, `GpuTexture`, `gpu_texture`, `gpu_paint`) are public
  Rune API, so they're Vivek's to pick.

## Open decisions (Vivek)

- See step 1 above: Rune upstream or fork, and the API shape.

## Unrelated, still open

The DNG crop crash (`IMG_20261201_154523.dng`) doesn't reproduce on the host, even with
phone GPU limits. It needs a device log (bug report or logcat).
