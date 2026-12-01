# Color-Grading Wheel Hue Mapping: Open-Source Survey & Recommendation for Prism

> **Status (2026-12-01): Option 1 adopted** as `builtin.color_grading` v2. A wheel's `hue` is now
> an HSV hue (0° red, 120° green, 240° blue). The app draws the wheel unwarped, the shader tints
> toward the OKLab hue of the wheel's saturated colour at that hue, and v1 edits are upgraded by a
> `migrate` callback in `prism-tools`. The context below describes v1.
>
> Two changes to Option 1 as written:
> - The saturated colour is not the plain HSV ramp, whose corners showed on the disc as spokes
>   every 60°. Both the wheel and the shader use the ramp's triangular average over ±15° (closed
>   form in `hue_srgb`), which keeps the HSV hue within 0.07° of the angle.
> - Option 1's note that the fitted rim has virtually the same OKLab hue is only roughly true.
>   The two differ by 1.1° on average and up to 6.1° near 250°, because the fitted saturation
>   mixes in white. The gap grows toward the centre as the disc whitens: at half radius it is
>   7.2° on average and up to 19.8°.

## Context: Prism's Mismatch in v1

In Prism, [`crates/prism-tools/tools/color_grading/shader.wgsl`](file:///home/vivek/.t3/scratch/2026-11-28-i-was-thinking-about-making-5424d2a7/crates/prism-tools/tools/color_grading/shader.wgsl#L1-L19) applies shadows/midtones/highlights tinting in OKLab:

```wgsl
fn tint(w: CoreWheel) -> vec2f {
    let h = radians(w.hue);
    return vec2f(cos(h), sin(h)) * w.sat * 0.1;
}
```

Thus the stored parameter `hue` (`0..360°`) is currently an **OKLab hue angle** (where sRGB red sits near `29°`, yellow near `110°`, green near `142°`, and blue near `264°`).

Meanwhile, the UI wheel in [`crates/prism-android/src/widgets.rs`](file:///home/vivek/.t3/scratch/2026-11-28-i-was-thinking-about-making-5424d2a7/crates/prism-android/src/widgets.rs#L114-L132) aims for a Lightroom-style, smooth, evenly spaced HSV appearance (`reference_srgb`). To maintain the invariant *"colour drawn under the puck = OKLab tint direction applied"*, [`wheel_tables()`](file:///home/vivek/.t3/scratch/2026-11-28-i-was-thinking-about-making-5424d2a7/crates/prism-android/src/widgets.rs#L552-L612) builds a 1024-entry inverse lookup table warping HSV hues onto OKLab angles (by up to ~51°). Because OKLab compresses green into ~30° while stretching red→yellow across ~80°, warping an HSV disc onto OKLab angles produces visibly uneven sectors and perceptible seams.

---

## Source-Code Survey of Open-Source Editors

Every finding below was verified directly against upstream source code (raw GitHub / KDE Invent files fetched on 2026-12-01).

### Summary Matrix

| Editor / Tool | (a) Engine Grading Space & Tint Math | (b) UI Wheel / Gradient Space & Spacing | (c) Drawn Angle = Applied Tint? | (d) Saved Parameter Format & Migration |
| :--- | :--- | :--- | :--- | :--- |
| **darktable** `color balance rgb` | **Filmlight Yrg / Ych** (CIE 2006 LMS) → Filmlight grading RGB (offset/slope/power); *JzAzBz / dtUCS 22 used only for saturation/brilliance* | **Filmlight Ych** (with `-30°` shift so red = `0°`); even in Yrg angle (sliders, not 2D wheel) | **Yes (exact)** in Yrg hue (up to gamut clip & display ICC) | `float` degrees `[0, 360]` in shifted Yrg; v1–v5 never migrated hue |
| **darktable** `color balance` (legacy) | **ProPhoto RGB / sRGB / working RGB** lift/gamma/gain or ASC CDL | **sRGB HSL** (7 hardcoded rainbow stops); even in HSL | **Approximate** (exact in RGB channel math, perceptual mismatch in ProPhoto) | `float[4]` RGB tuples (`lift`, `gamma`, `gain`), not hue degrees |
| **Ansel** `color balance rgb` | **Filmlight Yrg / Ych** (same as darktable) | **Filmlight Ych** (fixed Rec.709 γ=2.2 preview); even in Yrg angle (sliders) | **Yes (exact)** in Yrg hue (modulo fixed Rec.709 preview) | `float` degrees `[0, 360]` in shifted Yrg; compatible with darktable |
| **RawTherapee** Color Toning (`LabGrid`) | **CIE L\*a\*b\*** linear `(a*, b*)` offset interpolated by `L*` | **CIE L\*a\*b\*** 8×8 Cartesian grid (`Lab2XYZ → xyz2srgb`) | **Yes (exact)** in CIE Lab `(a*, b*)` | Cartesian `labgridALow/BLow/AHigh/BHigh` floats |
| **ART** Color/Tone Correction (`ColorWheel`) | **YUV** / **HSL** (SOP) / **JzAzBz** / **RGB**; engine converts HSL wheel angle → YUV tint direction via `hsl2rgb → rgb2yuv` | **Pure sRGB HSL** circular wheel; even in HSL | **Yes (exact)** in YUV & HSL modes; **approximate** in JzAzBz mode (reuses YUV direction) | Cartesian `(a, b) ∈ [-1, 1]²` in HSL wheel plane (or HSL degrees for sliders) |
| **Blender** Compositor Color Balance | **Scene-linear RGB** LGG or ASC CDL | **Even HSV or HSL** 64-sector wheel (`perceptual → scene-linear → OCIO display`) | **Yes (exact)** to stored RGB triplet (perceptual tint varies with LGG/CDL math) | Scene-linear RGB `float3` (`color_lift`, `color_gamma`, `color_gain`, etc.) |
| **Shotcut** Color Grading (MLT) | **Gamma-2.2 RGB** 1D LUT per channel (`lift_gamma_gain`) | **Non-uniform `QConicalGradient`** (green@135°, magenta@315°), pointer uses **even HSV** (`fromHsvF`) | **Approximate** (up to 15° visual/value mismatch around green/magenta) | RGB floats (`lift_r/g/b`, `gamma_r/g/b`, `gain_r/g/b`) |
| **Kdenlive** Lift/Gamma/Gain (MLT) | **Gamma-2.2 RGB** (MLT `lift_gamma_gain`) or Movit GPU LGG | Forked from Shotcut: same non-uniform `QConicalGradient` vs even `fromHsvF` | **Approximate** (same 15° mismatch as Shotcut) | RGB floats (`lift_r/g/b`, `gamma_r/g/b`, `gain_r/g/b`) |
| **Olive** + **OpenColorIO** | **OCIO `GradingPrimary` / `GradingTone`** in linear/log/video **RGBM** | **Even HSV** per-pixel wheel passed through OCIO display transform | **Yes (exact)** between wheel color and RGB value | `QVector4D` RGBM values (OCIO has no hue-angle grading param) |
| **Natron** (`ColorCorrect` OFX) | **Working RGB** (shadows/midtones/highlights gamma/gain/offset) | Standard HSV/RGB color picker (no polar grading wheel in OFX) | N/A (RGBA params) | RGBA floats |
| **GIMP / Krita** Color Balance | **sRGB** opponent channel shifts (`cyan_red`, `magenta_green`, `yellow_blue`) + optional HSL lightness preserve | Opponent RGB sliders (no grading wheel; Krita paint wheel supports HSV/HSL/HSI/HSY/YUV) | N/A (opponent RGB sliders) | 3 opponent floats per tonal range |

---

### Detailed Per-Editor Breakdown

#### 1. darktable — `color balance rgb`
- **Source:** [`src/iop/colorbalancergb.c`](https://github.com/darktable-org/darktable/blob/master/src/iop/colorbalancergb.c)
- **(a) Grading hue space & tint:** The 4-way grading controls (`global_H/C`, `shadows_H/C`, `midtones_H/C`, `highlights_H/C`) are defined in **Filmlight Yrg / Ych** (polar coordinates in a CIE 2006 LMS D65 chromaticity plane). Because Filmlight Yrg places red at `330°`, darktable applies a constant `-30°` offset so red lands at `0°` (lines 45–50):
  ```c
  // Filmlight Yrg puts red at 330°, while usual HSL wheels put it at 360/0°
  // so shift in GUI only it to not confuse people. User params are always degrees,
  // pixel params are always radians.
  #define ANGLE_SHIFT -30.f
  #define CONVENTIONAL_DEG_TO_YRG_RAD(x) (deg2radf(x + ANGLE_SHIFT))
  #define YRG_RAD_TO_CONVENTIONAL_DEG(x) (rad2degf(x) - ANGLE_SHIFT)
  ```
  In `commit_params` (lines 1148–1180), each zone calls `make_Ych(1.f, C, CONVENTIONAL_DEG_TO_YRG_RAD(H), Ych)` followed by `Ych_to_gradingRGB(Ych, ...)` to build Filmlight grading RGB vectors, which `process()` applies as offset (global), masked slopes (shadows/highlights), and power (midtones) (lines 735–758).
  *(Clarification: `saturation_formula` — switching between JzAzBz (2021) and darktable UCS (2022), lines 54–58 and 774–850 — governs the separate perceptual saturation, brilliance, and gamut-clipping stage, not the 4-way grading hue angle.)*
- **(b) UI gradient:** darktable uses Bauhaus sliders (not a 2D circular wheel). `paint_hue_sliders` (lines 1404–1420) samples `DT_BAUHAUS_SLIDER_MAX_STOPS` evenly across `[0°, 360°]` in the **same shifted Yrg space** (`h = CONVENTIONAL_DEG_TO_YRG_RAD(stop * 360.f)`), clamps chroma to `MIN(0.2f, max_chroma)` without negative RGB, and converts via `_YchToRGB` (lines 1352–1373) through the active output/display ICC profile. Hue spacing is **even in Yrg angle**, not HSV.
- **(c) Match:** **Exact** in Yrg hue (both UI and engine share `CONVENTIONAL_DEG_TO_YRG_RAD` + `make_Ych`), up to display gamut clamping.
- **(d) Storage & migration:** Stored as `float` degrees `[0.0, 360.0]` in shifted Yrg (`shadows_H`, `midtones_H`, `highlights_H`, `global_H`, lines 65–74). `legacy_params` (v1→v5, lines 204–510) only appended new fields (brilliance, mask fulcrum, vibrance/contrast, `saturation_formula`); hue angle semantics were never changed or migrated.

#### 2. darktable — legacy `color balance`
- **Source:** [`src/iop/colorbalance.c`](https://github.com/darktable-org/darktable/blob/master/src/iop/colorbalance.c)
- **(a) Space & tint:** Stores and applies RGB triplets `lift[4], gamma[4], gain[4]` (line 100) in ProPhoto RGB, legacy sRGB, or ASC CDL working RGB (lines 384, 588). The HSL sliders are purely a UI projection (`set_HSL_sliders`: `rgb2hsl` / `hsl2rgb`, lines 886, 902–911).
- **(b) UI gradient:** 7 hardcoded sRGB HSL rainbow stops (`0.0` red, `0.166` yellow, `0.322` green, `0.498` cyan, `0.664` blue, `0.830` magenta, `1.0` red; lines 1942–1948) — evenly spaced in HSL.
- **(c) Match:** Exact in RGB-channel math (`hsl2rgb` → RGB params), approximate perceptually when working in ProPhoto RGB.
- **(d) Storage & migration:** Stored as RGB floats, never hue degrees.

#### 3. Ansel (darktable fork)
- **Source:** [`src/iop/colorbalancergb.c`](https://github.com/aurelienpierreeng/ansel/blob/master/src/iop/colorbalancergb.c)
- **(a–d):** Retains darktable's Filmlight Yrg/Ych with `ANGLE_SHIFT = -30.f` (`DEG_TO_RAD`, lines 73–78) and 4-way grading RGB math. In `gui_init` (lines 2067–2088), Ansel paints the hue sliders directly from Ych (`{0.75f, 0.2f, DEG_TO_RAD(stop * 360.f)}`) via `Ych_to_XYZ` → `dt_XYZ_to_Rec709_D65` + `pow(1/2.2)` (a fixed Rec.709 preview rather than darktable's newer output-ICC gamut-clamped `_YchToRGB`). Spacing is even in Yrg angle; stored params are identical shifted-Yrg degrees.

#### 4. RawTherapee (`LabGrid` in Color Toning)
- **Source:** [`rtgui/labgrid.cc`](https://github.com/RawTherapee/RawTherapee/blob/dev/rtgui/labgrid.cc), [`rtgui/tools/colortoning.cc`](https://github.com/RawTherapee/RawTherapee/blob/dev/rtgui/tools/colortoning.cc), [`rtengine/improcfun.cc`](https://github.com/RawTherapee/RawTherapee/blob/dev/rtengine/improcfun.cc)
- **(a) Space & tint:** RawTherapee has no circular grading wheel; Color Toning's 2D widget is a Cartesian **CIE L\*a\*b\*** grid (`LabGrid`). `ImProcFunctions::colorToningLabGrid` (`improcfun.cc:6048–6075`) linearly interpolates `(a*, b*)` shifts between shadows (`labgridALow/BLow`) and highlights (`labgridAHigh/BHigh`) by pixel lightness `L*`.
- **(b) UI drawing:** `LabGridArea::on_draw` (`labgrid.cc:241–273`) renders an 8×8 Cartesian grid of CIE L\*a\*b\* cells (`L = 25000`, `a, b ∈ [-12000, +12000]`) via `Color::Lab2XYZ` → `Color::xyz2srgb`.
- **(c) Match:** **Exact** in CIE L\*a\*b\* `(a*, b*)`.
- **(d) Storage:** Stored as Cartesian `labgridALow/BLow/AHigh/BHigh` floats (scaled by `LABGRID_CORR_MAX`).

#### 5. ART (Another RawTherapee) — Color/Tone Correction `ColorWheel`
- **Source:** [`src/gui/colorwheel.cc`](https://github.com/artraweditor/ART/blob/master/src/gui/colorwheel.cc), [`src/engine/ipcolorcorrection.cc`](https://github.com/artraweditor/ART/blob/master/src/engine/ipcolorcorrection.cc)
- **(a) Space & tint:** ART's `ColorWheelArea` drives a multi-mode Color/Tone Correction engine (`YUV`, `JzAzBz`, `HSL` slope/offset/power, `RGB`). Crucially, `ipcolorcorrection.cc:149–176` bridges the HSL UI wheel to the engine's YUV chromaticity plane:
  ```cpp
  const auto hs2uv = [&](float h, float s, float &u, float &v) -> void {
      float R, G, B;
      Color::hsl2rgb(h, s, 0.5f, R, G, B);
      R /= 65535.f; G /= 65535.f; B /= 65535.f;
      float Y;
      Color::rgb2yuv(R, G, B, Y, u, v, ws);
      float s2;
      Color::yuv2hsl(u, v, h, s2);   // extract the working-space YUV hue angle
      Color::hsl2yuv(h, s, u, v);    // reconstruct (u, v) at user's radius s
  };
  const auto abcoord2 = [&](float x, float y, float &a, float &b) -> void {
      x = abcoord(x); y = abcoord(y);
      float h = atan2(y, x) / (2.f * RT_PI_F);
      float s = std::sqrt(SQR(x) + SQR(y));
      float u, v;
      hs2uv(h, s, u, v);
      a = v; b = u;
  };
  ```
  In YUV mode (lines 544–545, 587–589), `(abca, abcb)` is scaled by luminance `Y` and added to `(v, u)`. In HSL mode (lines 336–367), `hs2uv` → `yuv2rgb` builds slope/offset/power RGB multipliers. In **JzAzBz mode** (lines 329–331, 578–598), ART reuses the exact same YUV-mapped `(abca, abcb)` directly as `(az, bz)` offsets.
- **(b) UI wheel:** `ColorWheelArea::on_draw` (`colorwheel.cc:185–241`) renders every pixel directly in **even sRGB HSL**: `h = atan2(jj, ii) / (2π)`, `Color::hsl2rgb(h, s * factor, 0.5f, R, G, B)`.
- **(c) Match:** **Exact in YUV and HSL modes** because the engine converts the wheel's HSL angle to the working space's tint direction; **approximate in JzAzBz mode** because it reuses the YUV direction without re-projecting into JzAzBz.
- **(d) Storage:** Stored as normalized Cartesian `(a, b) ∈ [-1, 1]²` in the HSL wheel plane (and `hue[3]` in `[0, 360]` HSL degrees for HSL mode sliders).

#### 6. Blender Compositor (`Color Balance` node)
- **Source:** [`node_composite_color_balance.cc`](https://github.com/blender/blender/blob/main/source/blender/nodes/composite/nodes/node_composite_color_balance.cc), [`interface_region_color_picker.cc`](https://github.com/blender/blender/blob/main/source/blender/editors/interface/regions/interface_region_color_picker.cc), [`interface_widgets.cc`](https://github.com/blender/blender/blob/main/source/blender/editors/interface/interface_widgets.cc)
- **(a) Space & tint:** Operates in **scene-linear RGB** via Lift/Gamma/Gain (lines 236–254) or ASC CDL Offset/Power/Slope (lines 256–274) using RGB triplets (`color_lift`, `color_gamma`, `color_gain`, etc.).
- **(b) UI wheel:** `draw_but_HSVCIRCLE` (`interface_widgets.cc:3715–3796`) draws a 64-sector triangle fan with **even HSV or HSL** angles (`hsvcircle_vals_from_pos` → `color_picker_hsv_to_rgb`), then converts `perceptual_to_scene_linear_space` → `block_cm_to_display_space_v3` (OCIO display transform).
- **(c) Match:** **Exact** between drawn wheel color and the stored scene-linear RGB parameter (both run the identical HSV/HSL → perceptual → scene-linear conversion); perceptual hue shift on the graded image still depends on LGG/CDL channel math.
- **(d) Storage:** Scene-linear RGB `float3`, never hue degrees.

#### 7. Shotcut & Kdenlive (with MLT `lift_gamma_gain`)
- **Source:** [`shotcut/src/qmltypes/colorwheelitem.cpp`](https://github.com/mltframework/shotcut/blob/master/src/qmltypes/colorwheelitem.cpp), [`kdenlive/src/assets/view/widgets/colorwheel.cpp`](https://github.com/KDE/kdenlive/blob/master/src/assets/view/widgets/colorwheel.cpp), [`mlt/src/modules/plus/filter_lift_gamma_gain.c`](https://github.com/mltframework/mlt/blob/master/src/modules/plus/filter_lift_gamma_gain.c)
- **(a) Space & tint:** MLT's `calc_lift_gamma_gain` (`filter_lift_gamma_gain.c:54–95`) builds per-channel 1D LUTs in gamma-2.2–adjusted RGB from `lift_r/g/b`, `gamma_r/g/b`, `gain_r/g/b`.
- **(b) UI wheel:** Both Shotcut (`colorwheelitem.cpp:293–327`) and Kdenlive (`colorwheel.cpp:371–410`, forked from Shotcut) draw the disc with a `QConicalGradient` using **non-uniform stops** (`0°` red, `60°` yellow, `135°` green, `180°` cyan, `240°` blue, `315°` magenta, `360°` red, rotated `-105°`), while pointer interaction (`colorForPoint`, Shotcut line 177 / Kdenlive line 144) computes **standard even HSV** (`QColor::fromHsvF(theta / 2π, rad, val)`).
- **(c) Match:** **Approximate** — green and magenta are visually shifted by `15°` relative to `fromHsvF`'s `120°` and `300°`, so the color under the puck is slightly offset from the emitted RGB multiplier.
- **(d) Storage:** RGB floats (`lift_r/g/b`, `gamma_r/g/b`, `gain_r/g/b`) in MLT properties.

#### 8. Olive Video Editor & OpenColorIO
- **Source:** [`olive/app/widget/colorwheel/colorwheelwidget.cpp`](https://github.com/olive-editor/olive/blob/master/app/widget/colorwheel/colorwheelwidget.cpp), [`olive/app/node/color/ociogradingtransformlinear/ociogradingtransformlinear.cpp`](https://github.com/olive-editor/olive/blob/master/app/node/color/ociogradingtransformlinear/ociogradingtransformlinear.cpp), [`OpenColorIO/src/OpenColorIO/ops/gradingprimary/GradingPrimary.cpp`](https://github.com/AcademySoftwareFoundation/OpenColorIO/blob/main/src/OpenColorIO/ops/gradingprimary/GradingPrimary.cpp), [`GradingTone.cpp`](https://github.com/AcademySoftwareFoundation/OpenColorIO/blob/main/src/OpenColorIO/ops/gradingtone/GradingTone.cpp)
- **(a) Space & tint:** OpenColorIO's `GradingPrimary` and `GradingTone` operate exclusively on **RGBM** (`m_red, m_green, m_blue, m_master`) structs in linear, log, or video space; OCIO does not define a polar hue angle for primary/tone grading.
- **(b) UI wheel:** Olive's `ColorWheelWidget` (`colorwheelwidget.cpp:69–86, 151–177`) draws per-pixel **even HSV** (`Color::fromHsv(hue, sat, val_)`) converted through OCIO (`GetManagedColor`) for display.
- **(c) Match:** **Exact** between wheel color and RGB value (`GetColorFromTriangle` and `GetCoordsFromColor` are exact inverses).
- **(d) Storage:** `QVector4D` RGBM values.

#### 9. Natron, GIMP & Krita (Briefly)
- **Natron** ([`openfx-misc/ColorCorrect/ColorCorrect.cpp`](https://github.com/NatronGitHub/openfx-misc/blob/master/ColorCorrect/ColorCorrect.cpp)): Per-zone (master/shadows/midtones/highlights) RGBA `contrast/gamma/gain/offset` in working RGB; no polar grading wheel in the OFX plugin.
- **GIMP** ([`app/operations/gimpoperationcolorbalance.c`](https://github.com/GNOME/gimp/blob/master/app/operations/gimpoperationcolorbalance.c#L145-L249)) & **Krita** ([`plugins/filters/colorsfilters/kis_color_balance_filter.cpp`](https://invent.kde.org/graphics/krita/-/raw/master/plugins/filters/colorsfilters/kis_color_balance_filter.cpp)): Photoshop-style opponent RGB sliders (`cyan_red`, `magenta_green`, `yellow_blue` per tonal range) with optional HSL lightness preservation; no grading wheels. *(Krita's painting color selector `KisVisualColorModel` supports HSV, HSL, HSI, HSY, and YUV wheels, not OKLCH.)*

---

## Key Takeaway from the Survey

**Not a single mature open-source editor warps an HSV-designed wheel onto a perceptual space's hue angles.**

Among mature tools with **circular color-grading wheels**, the **overwhelming majority** (ART, Blender, Olive, Shotcut, Kdenlive) draw an **even HSV/HSL wheel** and convert the wheel coordinate to the engine's working space in the processing pipeline (ART's `hs2uv` is the exact photo-editor precedent for bridging an even HSL wheel to a non-RGB chromaticity plane). The only tools that display a perceptual/chromaticity space directly (darktable `color balance rgb`, Ansel, RawTherapee) use **linear sliders or Cartesian grids**, not Lightroom-style circular wheels, and accept non-HSV hue spacing.

---

## Options & Recommendation for Prism

### Option 1 (Recommended): Define `hue` in the wheel's HSV space; convert to OKLab tint direction in the shader
- **How it works:**
  - Remove the OKLab warp table (`warp`, `warp_lookup`) from [`crates/prism-android/src/widgets.rs`](file:///home/vivek/.t3/scratch/2026-11-28-i-was-thinking-about-making-5424d2a7/crates/prism-android/src/widgets.rs#L552-L634). Draw `reference_srgb` (even, smooth, Lightroom-like HSV with the fitted saturation/value curve) directly at angle `hue`.
  - In [`crates/prism-tools/tools/color_grading/shader.wgsl`](file:///home/vivek/.t3/scratch/2026-11-28-i-was-thinking-about-making-5424d2a7/crates/prism-tools/tools/color_grading/shader.wgsl#L1-L4), map `w.hue` (standard HSV degrees: `0°` red, `60°` yellow, `120°` green, `180°` cyan, `240°` blue, `300°` magenta) to an OKLab unit direction:
    ```wgsl
    // Convert w.hue -> pure sRGB rim color -> linear RGB -> core_to_oklab -> normalize(lab.yz)
    ```
    (`core_to_oklab` is already available in the shader prelude!) Then scale by `w.sat * 0.1`.
  - *(Note: using pure `hsv_srgb(w.hue, 1.0, 1.0)` vs the fitted rim's `s, v` gives virtually the same OKLab hue direction since HSV saturation/value changes barely shift OKLab hue; pure `hsv_srgb(w.hue, 1.0, 1.0)` keeps the shader self-contained and UI-independent.)*
- **Pros:**
  - **Best of both worlds:** Smooth, even, Lightroom-like wheel with zero seams AND exact *"color under puck = OKLab tint direction applied"* (just like ART's `hs2uv` for YUV).
  - **Intuitive saved numbers:** `0° = red, 60° = yellow, 120° = green, 240° = blue` matches Lightroom, CSS, HSV, and user expectations (vs raw OKLab's red at `29°`, yellow at `110°`).
  - **Simpler UI code:** Deletes the 1024-entry inverse-LUT warp machinery in `widgets.rs`.
  - **Tiny GPU cost:** ~15 ALU ops per wheel (3 wheels total), easily hoistable to uniforms later if desired.
- **Cons / Migration:**
  - Changes the meaning of stored `hue` degrees in `builtin.color_grading`. Because `tool.toml` is `version = 1`, if existing saved edits must be preserved, bump to `version = 2` and migrate old OKLab `hue` → HSV `hue` using the exact monotonic mapping already computed in `widgets.rs`.
  - Opposite sides of the wheel (`h` and `h + 180°`) are HSV-complementary (e.g., red/cyan, yellow/blue), not strictly OKLab-antipodal (`-a, -b`), though for sRGB primaries they are within ~10–15° of perceptual complements.

### Option 2: Native OKLCH for both wheel and shader (darktable / Ansel approach)
- **How it works:**
  - Draw the wheel natively in OKLCH (at constant lightness `L` and gamut-clamped chroma `C(h)`, or normalized max-RGB like darktable's `_YchToRGB`), with a fixed `-29°` shift so red sits at `0°` (mirroring darktable's `ANGLE_SHIFT = -30.f`).
  - Shader stays `vec2f(cos(h), sin(h))` (with the same `-29°` offset).
- **Pros:**
  - Exact perceptual uniformity and true antipodal OKLab complements (`h + 180°` cancels `h` exactly in OKLab).
  - Zero conversion in shader; matches darktable `color balance rgb` and Ansel.
- **Cons:**
  - **Does not look like Lightroom:** yellow-green is compressed, blue-purple is wide, and gamut-clamped OKLCH discs look either muted (if uniform chroma) or scalloped/cusped at the sRGB primaries (if maximized chroma).
  - Stored `hue` degrees don't match conventional HSV/Lightroom angles (yellow at `~81°` instead of `60°`).

### Option 3: Draw an even HSV wheel and keep raw OKLab angles in the shader (approximation)
- **How it works:**
  - Draw the unwarped HSV wheel; pass raw angle `hue` straight to `cos(h), sin(h)` in OKLab without conversion.
- **Pros:**
  - Zero code in shader, smooth wheel.
- **Cons:**
  - **Unacceptable mismatch (~51° max error):** Unlike Shotcut's 15° gradient-stop quirk, raw HSV vs OKLab puts yellow (`60°`) at OKLab orange-red (`60°` vs true OKLab yellow `110°`), green (`120°`) near yellow-green, and red (`0°`) at magenta-pink. Users dragging to yellow will visibly tint their photo orange.

### Verdict
**Adopt Option 1** (mirroring **ART**'s `hs2uv` pattern and the **majority** of circular-wheel editors): draw the smooth, unwarped HSV reference wheel in `widgets.rs`, store standard HSV degrees in `hue`, and convert `w.hue` → linear sRGB → `core_to_oklab` → `normalize(lab.yz)` in `shader.wgsl`.
