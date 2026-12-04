# In-camera lens corrections, brand by brand

Research note (2026-12-04). Scope: vignetting, distortion and lateral (transverse) chromatic
aberration data that cameras write into their raw files, for every brand in the owner's
list; whether Prism can read it with existing libraries or with rawler plus its own code;
effort and order.

Method. Facts come from public tag documentation (ExifTool tag-name pages, read as
documentation), the Adobe DNG specification 1.6.0.0, and 37 CC0 sample files from
raw.pixls.us (plus the six in `/tmp/opencode/raw_samples_vignette2`). The samples were
dumped with ExifTool 13.64, used as a command-line tool only, and their DNG opcode lists
were decoded with a throwaway script written from the spec. rawler 0.8.0 was read only to
find out what its public API exposes. No GPL or LGPL parser or correction code was read or
translated (darktable, RawTherapee, ART, LibRaw, dcraw, ExifTool's Perl, Exiv2).
Statements marked **[inferred]** follow from the samples but are not documented anywhere.
Statements marked **[unverified]** were not checked.

---

## 1. Summary

| Brand / format | Vignetting | Distortion | Lateral CA | Raw already corrected? | Recommendation | Effort |
|---|---|---|---|---|---|---|
| Sony ARW | ✅ shipped | ✅ 16/11-knot table, 0x7037 | ✅ 2×16/11-knot table, 0x7035 | No | rawler + our code | 2–3 d after the warp stage |
| Fujifilm RAF | ✅ shipped | ✅ 9-knot table, 0xf00b | ✅ 2×9-knot table, 0xf00f | No | rawler + our code | 2–3 d after the warp stage |
| Nikon Z NEF (incl. HE) | ✅ 3 coefficients, NEFInfo VignetteInfo | ✅ 3 coefficients, NEFInfo DistortionInfo | ❌ not found (possibly an undecoded NEFInfo block) | No | rawler + our code; the model must be fitted | 3–5 d |
| Nikon F DSLR NEF | ❌ (on/off flag only) | ❌ (flag only) | ❌ | No | lensfun only | — |
| OM System / Olympus ORF | ✅ shipped: 16-knot curve, ImageProcessing 0x0801 (undocumented; E-M1 II files with a non-trivial 0x080a skipped) | ⚠️ 4 floats, 0x150a/0x1510 (undocumented) | ⚠️ 6 floats, 0x150c (undocumented) | No | rawler + our code; distortion/CA model must be fitted | 3–5 d distortion + CA |
| Panasonic / Leica L & m43 RW2 | ❌ (on/off flag only) | ⚠️ DistortionInfo 0x0119, named but unexplained params | ❌ | No | rawler + our code for distortion; vignetting from lensfun | 3–5 d |
| Canon CR3, newest bodies (R5 II, R6 III, R8 II…) | ⚠️ 17-point curve in the CTMD track | ⚠️ curves in the CTMD track, plus opaque 0x402e/0x4033/0x4035 | ⚠️ probably in the same opaque blocks | No | Feasible only with real reverse engineering; defer | 5–8 d, high risk |
| Canon CR2 / older CR3 | ❌ (flags; data stays in the camera and DPP) | ❌ | ❌ | No | lensfun only | — |
| Pentax / Ricoh (PEF and DNG) | ❌ (LensCorr on/off flags) | ❌ | ❌ | No | lensfun only | — |
| Hasselblad 3FR/FFF | ❌ (XMP Phocus settings only) | ❌ | ❌ | No [inferred] | lensfun only (poor XCD coverage): not feasible in practice | — |
| Phase One IIQ | ❌ lens data (sensor flat-field only) | ❌ | ❌ | No | not feasible (Capture One LCC/profiles) | — |
| Leica M/Q/SL DNG | ❌ no vignetting opcode [vignetting likely baked in, inferred] | ✅ WarpRectilinear, N=3 | ✅ same opcode (per-plane) | Vignetting probably yes | DNG opcodes (our code) | Covered by the warp stage |
| Sigma fp DNG | ✅ GainMap (neutral in samples) | ✅ WarpRectilinear N=3 (identity in samples) | ✅ same | — | DNG opcodes | Covered |
| DJI DNG | ✅ FixVignetteRadial and/or GainMap | ✅ WarpRectilinear N=3 | ✅ same | No | DNG opcodes | +0.5 d for FixVignetteRadial |
| Google Pixel DNG | ✅ 4 Bayer GainMaps, shipped | ✅ WarpRectilinear N=1 (optional flag) | ❌ (N=1) | No | DNG opcodes | Covered by the warp stage |
| Samsung DNG | ⚠️ GainMaps present but 1×1 neutral | ❌ | ❌ | Shading probably yes [inferred] | Nothing to do | — |
| Older iPhone DNG (XS) | ✅ FixVignetteRadial | ❌ | ❌ | No | DNG opcodes | +0.5 d |
| Apple ProRAW | ❌ no opcodes | ❌ | ❌ | Yes [inferred]: demosaiced LinearRaw | Nothing to do | — |

✅ the data is there and its meaning is known. ⚠️ the data is there but its model has to be
worked out. ❌ the file has no usable data.

**The main finding.** Vignetting is the only lens correction Prism applies automatically
today. Distortion and CA exist only as the manual `geometry.distortion` slider. Every
distortion or CA source in the table needs the same missing piece: a **per-plane radial warp
stage** that runs before Geometry. With that stage built, DNG opcodes alone cover Leica,
Sigma, DJI, Pixel and Adobe-converted DNGs from every brand. Sony and Fujifilm follow at
once, because their tables are understood. Nikon Z, OM and Panasonic then become fitting
exercises. No existing library makes this cheaper (§4).

---

## 2. Per brand

### 2.1 Sony ARW (shipped: vignetting)

- **Where.** These live in the raw SubIFD, not in the makernote. 0x7031 VignettingCorrection
  and 0x7032 VignettingCorrParams. 0x7034 ChromaticAberrationCorrection and 0x7035
  ChromaticAberrationCorrParams. 0x7036 DistortionCorrection and 0x7037
  DistortionCorrParams. Copies also sit in the SR2SubIFD (0x797d/0x7980/0x7982) and the Sony
  makernote (0x035c, 0x03b8, 0x0064/0x17d0), plus on/off settings 0x2011/0x2012/0x2013.
- **Encoding (samples).** Each param tag starts with a count: 16 on full-frame frames and
  11 in APS-C/S35 crop mode, matching the makernote's `DistortionCorrParamsNumber`
  ("11 (APS-C)", "16 (Full-frame)"). The values are int16 knots equally spaced from the
  centre to the corner. The CA tag holds 2×count values (red, then blue).
  - A7 III 0x7037: `16 5 2 2 5 11 … 340 417`
  - A7 III 0x7035: `32 128 … -256` (16 R + 16 B)
  - A7R V S35: `11 …`, with trailing zeros up to 16
  - RX100 VII: 0x7036 = 17 and an 11-knot table
  - Prism applies 0x7035/0x7037 whenever the table is well formed, whatever 0x7034/0x7036
    say (A7 III and A7R V S35 write 0, compensation off, and still store tables), as
    Lightroom does.
- **Model.** Distortion and CA are splines in 2^-14 fixed point over 16 equally spaced
  knots, per the public write-up at
  <https://discuss.pixls.us/t/sony-raw-chromatic-aberration-correction-model/21153> (already
  cited in `makernote.rs`). The 11-knot crop-mode variant follows the same layout
  [inferred].
- **Raw corrected?** No. The tags are hints for the converter.
- **rawler.** Exposes nothing here; `makernote.rs` already reads the SubIFD with rawler's
  public `GenericTiffReader`.
- **Docs.** <https://exiftool.org/TagNames/Sony.html> lists the makernote and Tag2010 tags.
  The 0x70xx raw-IFD names appear in ExifTool's EXIF table.
- **Verdict.** rawler + our code. Extend `Radial::Equal` (the equally spaced Sony/Olympus table) to return per-plane radius scales.

### 2.2 Fujifilm RAF (shipped: vignetting)

- **Where.** FujiIFD: 0xf00b GeometricDistortionParams, 0xf00f ChromaticAberrationParams,
  0xf010 VignettingParams. rawler names all three in its private `FujiIFD` enum.
- **Encoding (X-T4 / X-H1 samples).**
  - All three tags start with the same header: one scale rational, then 9 normalised radii
    (`0.3535 … 1.0606`).
  - Distortion then has 9 values in percent. The XF16-55 gives `-1.17 … -6.43`. A prime
    with no distortion gives all zeros.
  - CA then has 2×9 values (red, blue), small radial offsets around ±1e-3.
  - Vignetting is already parsed by `makernote.rs`.
- **Model.** The same radius table as vignetting; the values are the relative radial
  displacement (distortion in %, CA as a fraction) at each knot [inferred from magnitudes;
  forum reading at
  <https://discuss.pixls.us/t/manufacturer-lens-correction-module-for-darktable/21543>
  gives "~4.27% distortion at the edge" for an X-T30 file].
- **Raw corrected?** No. 0x1045 LensModulationOptimizer applies to the JPEG.
- **Verdict.** rawler + our code. The parsing exists; only the warp is missing.

### 2.3 Nikon NEF

- **Z bodies.** The data sits in the NEFInfo block. ExifTool places it in SubIFD1 tag
  0xc7d5; see <https://exiftool.org/TagNames/Nikon.html>, NEFInfo.
  - Tag 0x0005 DistortionInfo: version "0100" at offset 0. Offset 4 is DistortionCorrection
    (1 = On (Optional), 2 = Off, 3 = On (Required)). RadialDistortionCoefficient1..3 are
    rational64s at offsets 20/28/36.
  - Tag 0x0006 VignetteInfo: VignetteCoefficient1..3, rational64s at offsets 36/52/68.
  - Z50, Z6 II and Z6 III (including a **High Efficiency** NEF) all carry real values, for
    example Z6 II with the 24-200: distortion `0.0239 -0.0238 0.0488`, vignette
    `1.284 -1.077 0.423`.
  - Tags 0x0007–0x0009 of NEFInfo are undecoded binary. They are the CA candidates
    [unverified].
- **F-mount DSLRs (D850 sample).** DistortInfo (0x002b) holds only AutoDistortionControl
  on/off, and VignetteControl (0x002a) is a strength setting. There are no coefficients.
- **Model.** Not documented. The obvious candidates are polynomials in r² (or r) with a
  normalisation chosen by Nikon. They can be pinned down without reading anyone's code:
  Z lenses with DistortionCorrection = 3 ("Required") always produce a corrected embedded
  JPEG, so fitting the raw against the camera's own JPEG preview gives ground truth for
  both distortion and vignetting.
- **Raw corrected?** No.
- **rawler.** rawler parses the Nikon makernote privately (`nef.rs`, `nef/lensdata.rs`).
  NEFInfo is a plain TIFF sub-IFD, so we read it ourselves.
- **Verdict.** rawler + our code. Z only; F-mount falls back to lensfun.

### 2.4 OM System / Olympus ORF (shipped: vignetting)

- **Shipped.** `makernote.rs` reads 0x0801 as gains equally spaced from the centre to the
  decoded frame's corner, 8192 = 1.0, and skips files whose 0x080a holds a non-trivial
  curve (E-M1 II with ShadingCompensation on; meaning unknown). Its module doc has the
  sample measurements: raws are not pre-corrected, and the flag does not gate the table.

- **Documented tags.** CameraSettings 0x050b DistortionCorrection and 0x050c
  ShadingCompensation, plus ImageProcessing 0x1011/0x1012. All four are on/off flags. 0x0206 LensDistortionParams (int16s[6]) is listed on
  <https://exiftool.org/TagNames/Olympus.html> without notes.
- **Undocumented ImageProcessing tags found in the samples.** These correct an existing
  Prism doc comment (§5).
  - **0x0801**: 16 int16 values, 8192 at the centre, rising monotonically. M.17mm f/1.8 on
    the E-M10 III: `8208 … 14730`. M.17mm f/1.2 on the OM-3: `8192 … 11715`. All zeros with
    no lens (E-M5 III, manual lens). This is a vignetting gain curve with 8192 = 1.0
    [inferred]. The corner gain of 1.80 (0.85 EV) for a 17mm f/1.8 is plausible.
  - **0x150a** and **0x1510**: 4 doubles, for example `-0.0757 -0.0062 0.0056 1`. The
    shape is a distortion polynomial plus a scale [inferred]. Two variants are present,
    perhaps for different crops or IS states [unverified]. With no lens the value is
    `0 0 0 1`.
  - **0x150c**: 6 doubles of about 1e-4..1e-3, for example `0.00066 -0.00028 -0.00035
    -0.00061 0.00098 0.00022`. This looks like CA, 3 coefficients each for red and blue
    [inferred]. With no lens it is all zeros.
- **Raw corrected?** No. The flags read 0 while the data is still present.
- **rawler.** rawler parses the Olympus makernote privately (`orf.rs`, `parse_makernote` is
  `pub fn` in that module). ImageProcessing is a sub-IFD at makernote tag 0x2040, which we
  can walk with the public TIFF reader.
- **Verdict.** rawler + our code. Vignetting shipped (above). Distortion and CA need the same JPEG-fitting approach as Nikon.

### 2.5 Panasonic (and Leica L/m43 bodies writing RW2)

- **Where.** RW2 IFD0 0x0119 DistortionInfo
  (<https://exiftool.org/TagNames/PanasonicRaw.html>). Its fields are DistortionParam02,
  04, 08, 09, 11 (int16s, scaled by 1/32768 in ExifTool's printout), DistortionScale,
  DistortionCorrection (index 7, low nibble), and DistortionN. Several indices are left
  unnamed.
- **Samples.** All three carry non-trivial values. GH5 with the Leica 12-60:
  `0.0032 -0.0095 … scale 1.0049`. G9 II and S5 II carry values too.
- **Vignetting.** Only the makernote 0x008a ShadingCompensation on/off flag. IFD0 0x011b
  and 0x0040–0x0048 are undecoded binary [unverified whether shading lives there]. No CA
  data found.
- **Raw corrected?** No.
- **Verdict.** rawler + our code for distortion; the model has to be fitted, and the
  distortion is often large on m43 kit zooms. Vignetting and CA come from lensfun.

### 2.6 Canon CR2 / CR3

- **Flags (all bodies).** VignettingCorr 0x4015 and VignettingCorr2 0x4016:
  PeripheralLighting, DistortionCorrection, ChromaticAberrationCorr and the DLO settings,
  all on/off or strength values. LightingOpt 0x4018 holds PeripheralIlluminationCorr and
  DigitalLensOptimizer. The correction data itself is stored in the camera body and in DPP,
  not in the file, on CR2 and older CR3 (5D IV and R10 samples).
- **Newest CR3 bodies.** ExifTool documents a **CTMD type-14 "LensCorrectionInfo"** record
  "found in EOS R5 Mark II, R6 Mark III and R8 Mark II CR3 files"
  (<https://exiftool.org/TagNames/Canon.html>). The R6 III sample (RF50 f/1.4) shows:
  - `LensCorrectionPoints 17`
  - `PeripheralIlluminationCurve 8191 8079 … 5095` (8191 = unity)
  - `LensCorrectionPositions 757 … 4543` (units unclear: not pixels of the 6960-wide frame
    [unverified])
  - `LensCorrectionCurve1 16384 … 16807` (16384 = unity)
  - Curve2 and Curve3
  - Opaque makernote arrays 0x402e/0x4033/0x4035/0x4045 (LensCorrectionData1–4), with
    rows that look per-channel. 0x4035 is filled on the R5 II and R6 III and zero on the R10.
- **rawler.** It reads CR3 CMT boxes and one CTMD record privately. The CTMD track would
  need our own BMFF walk.
- **Verdict.** Vignetting on three bodies is within reach once the position units are
  understood. Distortion and CA need real reverse engineering of the curves. Defer; use
  lensfun for Canon.

### 2.7 Pentax / Ricoh (PEF and in-camera DNG)

- Makernote 0x007d LensCorr: DistortionCorrection, ChromaticAberrationCorrection,
  PeripheralIlluminationCorr and DiffractionCorrection, all on/off
  (<https://exiftool.org/TagNames/Pentax.html>). The K-3 III, KP and GR III DNGs carry no
  opcode lists and no coefficients.
- **Verdict.** lensfun only.

### 2.8 Hasselblad (3FR/FFF)

- The X1D II and X2D samples hold only XMP Phocus settings
  (`ImageCorrectionApplyLensCorrection True`, `LensCorrection 7`, `VignetteAmount 100`).
  Phocus corrects from its own lens database. No coefficients were found.
- **Verdict.** Not feasible from the file. lensfun has little XCD coverage [unverified].

### 2.9 Phase One (IIQ)

- The IQ3 100MP sample carries **sensor** flat-field tables (0x040b RedBlueFlatField, 0x0410
  AllColorFlatField2), which rawler's `iiq.rs` already applies during decoding. There is no
  lens data; Capture One uses LCC shots and its own profiles.
- **Verdict.** Not feasible beyond what the decoder already does.

### 2.10 Leica (M/Q/SL DNG)

- **Q2** (fixed 28mm): OpcodeList3 holds **WarpRectilinear with N = 3**, i.e. per-plane
  distortion plus lateral CA, e.g. kr = `0.9996 -0.0479 -0.0982 0.0555` for R, with G and B
  slightly different. OpcodeList1 holds a FixBadPixelsConstant.
- **SL2 + TTArtisan** (manual lens): the same opcode, identity coefficients.
- **M10-R + Summicron-M 50**: no opcodes at all.
- There is no vignetting opcode in any Leica sample. Leica most likely applies vignetting
  in camera for coded lenses [inferred, unverified against Leica documentation].
- **Verdict.** Generic DNG opcodes; nothing Leica-specific.

### 2.11 Sigma (fp DNG; Foveon X3F is out of scope)

- The fp still has OpcodeList2 with a GainMap (21×31, neutral in the sample) and
  OpcodeList3 with an identity WarpRectilinear N=3. A cinema DNG has a neutral 32×32×3
  GainMap. Non-identity values with an electronic L-mount lens are expected [unverified].
- **Verdict.** Generic DNG opcodes.

### 2.12 DJI (DNG)

- **FC7303 (Mini 2):** OpcodeList3 holds **FixVignetteRadial** (k0..k4 =
  `1.88 -6.71 20.66 -25.03 10.28`, centre 0.5/0.5), a WarpRectilinear N=3 with the same
  coefficients for every plane (distortion only), and a 49×65×3 GainMap with range
  0.97–1.16.
- **FC4382:** a WarpRectilinear N=3 only.
- **Verdict.** Generic DNG opcodes. Prism has to add FixVignetteRadial, which is
  evaluated straight into the existing `GainMap` path.

### 2.13 Google Pixel, Samsung, Apple

- **Pixel 4a / 8 Pro:** OpcodeList2 holds 4 GainMaps (one per Bayer phase, 30×40, max gain
  3.2–4.2), already applied by Prism. OpcodeList3 holds WarpRectilinear N=1 flagged
  *optional*: real coefficients on the 8 Pro, identity on the 4a. There is no per-plane CA.
- **Samsung S22 / S23 Ultra:** OpcodeList2 holds 4 GainMaps of **1×1 = 1.0**, flagged
  optional. The pixels are most likely shading-corrected already [inferred]. No warp.
- **iPhone XS:** OpcodeList3 holds FixVignetteRadial.
- **iPhone 12 Pro (ProRAW, DNG 1.4 + ProfileGainTableMap + SemanticName masks):** the image
  is demosaiced LinearRaw (Photometric 34892, 3 samples) with no lens opcodes. Lens
  corrections appear pre-applied [inferred]. ProfileGainTableMap (DNG 1.6, spec §
  "ProfileGainTableMap") is a local tone map, not a lens correction.
- **Verdict.** Generic DNG opcodes cover all of them. Apple ProRAW and Samsung need nothing.

---

## 3. The DNG opcodes Prism needs (DNG spec 1.6.0.0, Chapter 7)

The spec was read from the copy at
<https://paulbourke.net/dataformats/dng/dng_spec_1_6_0_0.pdf>, because Adobe's helpx host
returns 403 to automated fetches. The canonical page is
<https://helpx.adobe.com/camera-raw/digital-negative.html>.

- OpcodeList1 51008, OpcodeList2 51009, OpcodeList3 51022: these are applied respectively
  to the raw as read, after linearisation, and after demosaic.
- **WarpRectilinear (ID 1, DNG 1.3).**
  - Parameters: N (1 or one per plane), then per plane kr0..kr3 and kt0, kt1, then the
    normalised centre (ĉx, ĉy).
  - Model: for an output pixel at normalised radius r (r = 1 at the farthest pixel from
    the centre), the source position is `c + m·(f·Δ + tangential)`, where
    `f = kr0 + kr1 r² + kr2 r⁴ + kr3 r⁶`.
  - Per-plane coefficients carry lateral CA.
- **WarpFisheye (ID 2):** `f = (kr0 θ + kr1 θ³ + kr2 θ⁵ + kr3 θ⁷)/r` with θ = arctan r.
- **FixVignetteRadial (ID 3):** k0..k4 and a centre.
  `gain = 1 + k0 r² + k1 r⁴ + k2 r⁶ + k3 r⁸ + k4 r¹⁰`, with r normalised to the farthest
  pixel. This is a plain gain, so it converts into Prism's `GainMap`.
- **GainMap (ID 9):** already supported (`dng.rs`).
- **WarpRectilinear2 (ID 14, DNG 1.6).** Radial terms run to r¹⁴, odd terms are included,
  there is a valid-radius clamp and a reciprocal option. The "skip rule" says that an
  *optional* WarpRectilinear2 makes a reader skip the immediately following
  WarpRectilinear or WarpFisheye. `dng.rs` already notes this rule.

**Proposed internal model.** One representation covers every source: Sony and Fuji
splines, Nikon, OM and Panasonic polynomials, and the DNG warps. It is **per-plane radial
lookup tables** (r_src / r_dst against r, sampled over 0..1 of the frame half-diagonal)
plus the existing `GainMap` for vignetting. A polynomial is sampled into the table; a spline
is interpolated into it. One shader serves all brands: sample R, G and B at their own
scaled radius. Tangential terms (kt0, kt1, which are zero in every sample) can wait.

---

## 4. Libraries

| Library | Licence | What it gives for this | Usable in MIT Prism? |
|---|---|---|---|
| **rawler** 0.8.0 (already a dependency) | **LGPL-2.1** (crates.io metadata) | Decoding, the public TIFF/IFD reader, `RawMetadata.lens` (lens identification). Makernotes are parsed privately per decoder; the Fuji tag IDs are named but not exposed; no correction values reach the public API. | Already in use. See the licence note below. |
| **LibRaw** (C++) | LGPL-2.1 **or** CDDL-1.0 (<https://github.com/LibRaw/LibRaw>, COPYRIGHT) | Lens identification in its makernote structs. Its documented API exposes no correction coefficients as far as the public structs show [unverified in detail]. Would need an NDK C++ build plus FFI. | Possible under CDDL-1.0 (file-level copyleft), but it adds nothing for corrections. **Not recommended.** |
| **lensfun** (C) / `lensfun` Rust port 0.7.0 | Library LGPL-3.0; database CC BY-SA 3.0 | Lab-measured profiles for distortion, TCA and vignetting, by lens. Prism already embeds a CC BY-SA vignetting extract and imports user XML with its own parser. | Data: yes, with attribution and share-alike on the data file. The C library and Rust port are LGPL-3: avoid, and keep the independent reader. |
| **Exiv2** / `rexiv2` | GPL-2.0+ / GPL-3.0+ | Tag reading, including some makernotes | **No** (GPL). Its tag-list docs can be read as documentation. |
| **ExifTool** | Perl, GPL-1+/Artistic | The best tag documentation; used here only as a CLI dump tool | Docs only. Not embeddable on Android anyway. |
| **Adobe DNG SDK** (C++) | Adobe's own royalty-free licence ("use, reproduce, modify, distribute and sublicense"), classed as proprietary-free; plus the separate DNG Specification patent licence | The reference implementation of all opcodes | Legally possible, but a large C++ dependency for maths the spec already defines. **Not recommended.** See the patent-notice point in §5. |
| `kamadak-exif` (BSD-2), `little_exif` (MIT/Apache) | Permissive | Standard EXIF only, no makernotes | Not useful here |
| `dng` crate | AGPL-3.0 | — | No |

Sources: crates.io API metadata for rawler, kamadak-exif, rawloader, lensfun, rexiv2,
little_exif and dng (queried 2026-12-04); <https://github.com/LibRaw/LibRaw>; the DNG SDK
licence text mirrored at
<https://android.googlesource.com/platform/external/dng_sdk/+/b76282adc88bc87cc28ce629f45c9051efd95e53/LICENSE>;
the DNG patent licence at
<https://open.windriver.com/info/uni-license-list/licenses/adobe-dng-spec-patent.html>.

**darktable as a reference point (GPL, docs only).** darktable's "embedded metadata"
lens-correction mode
(<https://docs.darktable.org/usermanual/development/en/module-reference/processing-modules/lens-correction/>)
is described in the 2020 PR thread as Sony and Fujifilm only. Forum answers from 2025
(<https://discuss.pixls.us/t/embedded-metadata-lens-correction/49649>) still say "only
Sony and Fuji bodies", and that Nikon "has not been easy". So supporting Nikon Z, OM and
Panasonic would go beyond the open-source state of the art. That is a reason to budget
fitting time, not a blocker.

---

## 5. Points that need the owner's attention

1. **rawler is LGPL-2.1 and statically linked into an MIT app.** This is not new, but it is
   relevant to "use existing libraries". LGPL-2.1 §6 requires that users can relink the app
   against a modified rawler, for example by shipping object files or the source on request.
   Either accept and document this, or plan a decoder swap. No change was made here.
2. **DNG patent licence notice.** Adobe's DNG Specification patent licence asks compliant
   implementations to carry a specific notice in their source and documentation. Prism
   already reads DNG, and a search of the repo (README, LICENSE, sources) found no such
   notice.
3. **A distortion/CA stage is new public surface.** At minimum it needs a tool or param
   for "lens corrections: distortion / CA (auto)" and a saved-edit field, in `tool.toml` or
   the record. It also has to interact with the Geometry auto-fit crop. That decision is
   the owner's.
4. **`makernote.rs` doc comment was wrong for ORF** (it said the ORF samples "contain no
   shading table"). Fixed when ORF vignetting shipped: the module now reads the 0x0801
   curve and documents it (§2.4).

---

## 6. Recommended order

1. **Engine: per-plane radial warp stage, plus DNG WarpRectilinear, WarpFisheye,
   WarpRectilinear2 and FixVignetteRadial.** About 1.5–2 weeks: the stage, resampling,
   auto-scale or crop, the UI toggle and tests. This unlocks Pixel, DJI, Leica, Sigma, the
   iPhone XS family and every Adobe-converted DNG. FixVignetteRadial alone is half a day
   and can ship first through the existing `GainMap` path.
2. **Sony distortion + CA.** 2–3 days. The data and model are understood, and Sony has the
   largest mirrorless user base.
3. **Fujifilm distortion + CA.** 2–3 days. The table parsing already exists.
4. **Nikon Z vignetting + distortion.** 3–5 days. The coefficients are clean, and the model
   is fitted against the always-corrected embedded JPEG. Moderate risk.
5. **OM/Olympus distortion + CA.** Vignetting (0x0801) has shipped. Distortion + CA: 3–5
   days of fitting.
6. **Panasonic distortion.** 3–5 days of fitting. Vignetting stays on lensfun.
7. **lensfun distortion and TCA.** 2–3 days once step 1 exists. Extend the embedded
   extract and the XML reader beyond `vignetting`. This is the fallback for Canon, Pentax,
   Ricoh, F-mount Nikon and Hasselblad.
8. **Canon CTMD (R5 II / R6 III / R8 II).** 5–8 days, high risk. Revisit when more bodies
   carry it.

Not feasible from file metadata: Pentax/Ricoh, Hasselblad, Phase One, older Canon, Nikon F
DSLRs. Apple ProRAW and Samsung need nothing.

The order assumes Sony and Canon lead interchangeable-lens camera use, followed by Nikon,
Fujifilm, then Panasonic and OM System, and that phone DNGs are the largest raw source on
Android [unverified ranking, no market-share source checked].
