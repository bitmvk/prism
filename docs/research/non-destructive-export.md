# Non-destructive export: keeping exported photos re-editable

Research note (2026-12-04). The owner wants an optional, off-by-default setting that exports
images so that the edits stay re-editable. This note surveys how other apps and standards do
it and recommends one design for Prism. Nothing here is implemented. Prism was read at
`9a0d238`.

Labels: **[verified]** = an official page or spec says so. **[unverified]** = secondary
sources, forums, or memory of the app; check before relying on it.

---

## 1. Prism today

- **Export** ([engine.rs `export_to_impl` / `export_jpeg_bytes`](../../crates/prism-core/src/engine.rs)):
  renders full resolution and writes JPEG (q 92 on Android), PNG 8 or PNG 16. It embeds an
  ICC profile and **nothing else**: no EXIF, no XMP, no edit record.
- **Edit record** ([edit.rs `EditRecord`](../../crates/prism-core/src/edit.rs)): JSON with
  `format_version`, `source: { id, content_hash }`, working space, raw block, stack (tool
  ids + params, mask stacks), output target, **`blobs`** (frozen masks, LUTs, ...) and
  `next_id`.
  - Size: a few KB for slider edits. **Brush strokes** store every point (`StrokePoint {
    at, pressure }`), which is about 40–60 bytes each in pretty JSON, so heavy brushing
    reaches hundreds of KB to a few MB. **Blobs** can be huge: a frozen full-resolution
    `R32Float` mask is 4 bytes/px, about 96 MB at 24 MP.
- **Stores** ([io.rs](../../crates/prism-core/src/io.rs)): `SidecarStore`
  (`<source>.prism.json`) and `CatalogStore` (app-private JSON per source hash). On
  Android the app currently uses a no-op `SessionStore`. Brief C is adding a persistent
  library.
- A record names tools by id and version. Re-editing needs the same tools, including any
  third-party tool packages.

---

## 2. Survey

| App / standard | What is stored | Where | Size cost | Other apps see | Re-open behaviour | Gotchas |
| --- | --- | --- | --- | --- | --- | --- |
| **Snapseed (iOS)** | Edit stack | iOS: **Save** keeps "the non-destructive edit stack on the original image"; **Save a copy** puts it on a duplicate JPEG; **Export** flattens. **[verified]** ([Save, Share, Export](https://support.google.com/snapseed/answer/6155519?hl=en)) The storage is almost certainly Apple Photos adjustment data (PHAdjustmentData). **[unverified]** | Small | "Lightroom, Image Capture, and iPhoto cannot read this non-destructive format". Uploading to Drive/Dropbox flattens. **[verified]** ([6307084](https://support.google.com/snapseed/answer/6307084?hl=en)) | Open in Snapseed → stack restored → Revert/modify | Depends on the platform library. Leaves the device flattened. |
| **Snapseed (Android)** | Help only says Export → Save. **[verified]** Older versions reopened the stack from saved JPEGs. Users report newer Android builds no longer can. **[unverified]** | XMP in the JPEG **[unverified]** | — | Normal JPEG | Unclear in current versions | Undocumented; behaviour has changed between versions. |
| **Google Photos** | Original + edit settings. "Revert" undoes edits saved with Save; copies can't be reverted. **[verified]** ([Edit your photos](https://support.google.com/photos/answer/6128850)) Reports say the original is kept "inside" the edited file, and since 2026 the adjustments are retained so you can continue editing on Android 11+. **[unverified]** ([Android Authority](https://www.androidauthority.com/google-photos-save-upgrade-3733730/)) | In the file / Google's cloud. The exact layout is undocumented. | Up to about 2× (if the original is embedded) | Normal JPEG | Edit → Revert / continue editing | A known bug made saved edits vanish from WhatsApp/Telegram pickers; the workaround was "save as copy". **[unverified]** ([9to5Google](https://9to5google.com/2026/10/29/google-photos-edited-pictures-bug-fix/)) This shows the risk of rewriting the user's file in place. |
| **Apple Photos** | Original + rendered + adjustment data. Only the latest `PHAdjustmentData` (format id, version, opaque data) per asset. **[verified]** ([PHAdjustmentData](https://developer.apple.com/documentation/photos/phadjustmentdata)) | The library. When exported with all data: `IMG_0001.HEIC` + `IMG_E0001.HEIC` + `IMG_0001.AAE` (plist). **[unverified]** (forums) | AAE is a few KB, plus a rendered copy | AAE is ignored by others. Without it, Photos imports two separate photos. | Photos re-applies; third parties can't (e.g. Immich ignores .AAE). | Sidecars get separated. The format is opaque per app (only the app with that format id can re-edit). |
| **Lightroom (cloud/mobile)** | Develop settings (`crs:` XMP) | In the cloud catalog. Export **DNG** embeds settings in the DNG's XMP. "Original + Settings" export exists, but forum reports disagree on whether mobile writes a sidecar, and a 2024 report says settings were missing from DNG exports. **[unverified]** ([Adobe community](https://community.adobe.com/t5/lightroom-ecosystem-cloud-based-discussions/does-lightroom-mobile-create-a-sidecar-file/m-p/14849121)) | XMP: KB, larger with masks | DNG: any raw app opens it, but **unedited** (only Adobe reads `crs:`) | Lightroom/ACR re-apply | Even Adobe's own route is buggy on mobile. A rendered JPEG with `crs:` XMP is not re-editable from the original. |
| **Lightroom Classic / ACR** | `crs:` develop settings | `.xmp` sidecar for proprietary raws. **Embedded** XMP for JPEG/TIFF/PSD/DNG. **[verified]** (Adobe XMP docs, long-standing) | KB | Sidecar-aware apps (darktable imports some `crs:`) | Re-applies to the original | Sidecars must travel with the raw. |
| **DNG `OriginalRawFileData`** | The whole original raw file, compressed, inside a DNG, alongside converted raw data. **[verified]** (tag exists; ExifTool DNG tables) | DNG tag | About +100 % (users report "nearly doubles") **[unverified]** | Normal DNG | DNG Converter can extract the original | Adobe's own Enhanced/Denoise DNGs drop it. |
| **darktable** | Full history stack + shapes, as XMP | `.xmp` sidecar. Optionally **embedded in exported JPEG/TIFF** ("develop history"). The exported file can be loaded back as a sidecar onto the *original raw*. **[verified]** ([export](https://docs.darktable.org/usermanual/4.8/en/module-reference/utility-modules/shared/export/), [history stack](https://docs.darktable.org/usermanual/stable/en/module-reference/utility-modules/lighttable/history-stack/)) | KB–100s of KB | Normal JPEG | Needs the original raw too | The manual: embedding "may fail without notice, e.g. if certain size limits are exceeded", so "do not rely on this feature for backup". **[verified]** |
| **RawTherapee / ART** | Processing profile | `.pp3` / `.arp` sidecar next to the raw **[verified]** (project docs, long-standing) | KB | — | Needs the original | Sidecar only. |
| **Photoshop / Affinity** | Layers, smart objects (which embed the original), adjustment layers | Whole-document formats (PSD/PSB, .afphoto) | Several × the image | PSD has a flattened composite others can show. .afphoto is opaque. | Full re-edit | Not a "photo you share"; heavy. |
| **Google Ultra HDR** | Primary JPEG + a gain-map JPEG | Extra images **after the primary**, declared in the primary's XMP with `Container:Directory` (`Item:Semantic` Primary/GainMap, `Item:Mime`, `Item:Length`, `Item:Padding`), plus MPF. **[verified]** ([Ultra HDR spec](https://developer.android.com/media/platform/hdr-image-format)) | Gain map: small | "Readers that don't support the new format read and display the conventional ... image" **[verified]** | — | Shows that appending items after the primary is a shipped, Android-native pattern. |
| **Google Motion Photo** | Primary still + an MP4 | Same `Container:Directory` mechanism. The video is appended and "must be at the end of the file". Mime types include `image/jpeg`, `image/heic`, `image/avif`, `video/mp4`. **[verified]** ([Motion Photo spec](https://developer.android.com/media/platform/motion-photo-format)) | MB | Normal JPEG | — | The spec defines only Primary/GainMap/MotionPhoto semantics. A custom semantic is an extension others will ignore. |
| **XMP in JPEG** | Any XMP | APP1. One APP segment carries at most 65 533 payload bytes (16-bit length field). **[verified]** ([JFIF](https://en.wikipedia.org/wiki/JPEG_File_Interchange_Format)) Larger data uses **ExtendedXMP**: `xmpNote:HasExtendedXMP` = MD5 GUID, chunks in extra APP1 segments with GUID/length/offset. **[verified]** (XMP spec Part 3 §1.1.3.1, as implemented in [Skia](https://skia.googlesource.com/skia/+/HEAD/src/codec/SkJpegXmp.cpp)) | Packet + base64 inflation if binary | Others ignore unknown namespaces | — | Many tools drop or mangle ExtendedXMP. Binary must be base64'd. |
| **HEIF / AVIF** | Many items: images, auxiliary images, metadata items. Derived images (grid, crop, rotation, overlays) "enable non-destructive image editing". **[verified]** ([HEIF](https://en.wikipedia.org/wiki/High_Efficiency_Image_File_Format)) | Inside the ISOBMFF box structure | Efficient | HEIF readers show the primary | — | Prism has no HEIF writer. The `image` crate has none. |
| **JPEG XL** | ISOBMFF-style boxes: `Exif`, `xml `, `jumb`, Brotli-compressed `brob`. `jbrd` rebuilds the original JPEG **bit-exactly** at about 20 % smaller. **[verified]** ([libjxl format overview](https://github.com/libjxl/libjxl/blob/main/doc/format_overview.md)) | Boxes | Good | Limited Android support today | — | Nice future option. Not a sharing format yet. |

### 2.1 Metadata survival (the main practical gotcha)

- **Messengers.** Signal strips metadata. WhatsApp strips it from photo messages and
  recompresses, but keeps the file intact when sent "as document". Telegram's default is
  reported inconsistently. **[unverified]** (vendor blogs, e.g.
  [fast.io](https://fast.io/resources/whatsapp-telegram-signal-photo-metadata-preservation/))
  Recompression also drops anything appended after the image.
- **Cloud.** Drive/Dropbox keep bytes, but Snapseed says such uploads flatten its edits
  **[verified]** for Snapseed's iOS format. Google Photos "Storage saver" recompresses. Its
  effect on XMP/trailers is unknown **[unverified]**.
- **Re-saving tools.** Gallery "rotate", metadata editors and Android `ExifInterface`
  rewrites may or may not keep XMP and data after the image. Ultra HDR and Motion Photo rely
  on the same trailing data, so mainstream Android tools increasingly preserve it.
  **[unverified]**; test on target devices.

**Conclusion:** no scheme survives messengers. Re-editability is for **files the user keeps**
(local storage, Drive/SAF folders, USB transfer). The design must also **fail safe**: a
stripped file is just a normal photo.

---

## 3. Design options for Prism

| | A. Record only (linked) | B. Self-contained JPEG (recommended) | C. Sidecar file | D. DNG with embedded original |
| --- | --- | --- | --- | --- |
| Contents | Rendered JPEG + compressed record in the file. The original stays on the device, found by `content_hash`. | Rendered JPEG + compressed record + **the original's bytes**, in one file | `photo.jpg` + `photo.jpg.prism.json` (+ original elsewhere) | Raw data + `OriginalRawFileData` + record XMP + rendered preview |
| Size (JPEG original, 12 MP) | +KB | about +100 % (export 4 MB + original 4 MB) | +KB | n/a |
| Size (RAW original) | +KB | **+25–80 MB** (raw size) | +KB | about the raw ×1–2 |
| Works after the original is deleted or the file is moved to another phone | No | **Yes** | Only if both files travel | Yes |
| Other apps see | Normal JPEG | Normal JPEG (trailing data ignored) | JPEG + a stray JSON | A raw: other apps show it **unedited** |
| Prism needs | Record embed + lookup by hash (library) | Container writer/reader, EXIF copy | Two SAF writes (awkward on Android: one picker per file) | A DNG writer (Prism has none) |

C is fragile on Android: SAF gives one file per save dialog, and sharing sends one file. D
loses the "normal photo" property and needs a DNG writer. A is tiny but breaks exactly when
non-destructive export matters most (moving or sharing the file, or clearing the library).

---

## 4. Recommendation: B, a re-editable JPEG in a Google-style container

A JPEG whose first image is the normal edited export, with Prism's data appended as
container items. The same mechanism ships in Ultra HDR and Motion Photo files, so any
viewer shows the edit, and Prism can recover the original and the record.

### 4.1 File layout

```
SOI
APP1  Exif      ← copied from the original (orientation reset to 1), new Software tag
APP1  XMP       ← standard packet:
                    Container:Directory = [
                      { Item:Semantic="Primary",  Item:Mime="image/jpeg" },
                      { Item:Semantic="Original", Item:Mime="<original mime>",
                        Item:Length=N1 },
                      { Item:Semantic="Edit",     Item:Mime="application/vnd.prism.edit+json",
                        Item:Length=N2 } ]
                    prism:Version=1, prism:SourceHash=<content_hash>,
                    prism:RecordFormat=<FORMAT_VERSION>
APP2  ICC
...   primary JPEG (the rendered export)
EOI
[ original file bytes, exactly as imported ]   ← N1 bytes
[ edit record: JSON, zstd/deflate-compressed ] ← N2 bytes, last
```

- Namespaces: Google's `Container` / `Item` (`http://ns.google.com/photos/1.0/container/`,
  `.../container/item/`) plus a small `prism:` namespace for the version and hash. The
  `Original` and `Edit` semantics are **Prism extensions**. Google's specs define only
  Primary/GainMap/MotionPhoto, so other readers ignore them. This is allowed in practice,
  but the format is ours to document.
- **Why append rather than use APP segments:** the original is MBs and the record can exceed
  64 KB. Appending avoids ExtendedXMP chunking and base64. darktable's "may fail when size
  limits are exceeded" warning is exactly the APP-segment limit.
- **Ordering with future Ultra HDR export:** a `GainMap` item goes right after Primary. Ours
  follow it. Never combine with Motion Photo (its video must be last).
- **Blobs:** frozen masks and other big blobs go into the record compressed. If a record
  would exceed a cap (say 32 MB compressed), either skip it with a toast or store a
  "flattened up to here" marker. **Owner decision.**

### 4.2 Size impact (estimates)

| Original | Normal export | Re-editable export |
| --- | --- | --- |
| 12 MP phone JPEG (about 4 MB) | about 4–5 MB | about 8–9 MB (about 2×) |
| 50 MP phone JPEG / HEIC (about 10–15 MB) | about 12 MB | about 25 MB |
| 24 MP camera raw (ARW/CR3/NEF, about 25–50 MB) | about 8 MB | **about 35–60 MB** |
| 50 MP ProRAW/Pixel DNG (about 50–80 MB) | about 15 MB | **about 65–95 MB** |
| Record | — | a few KB (sliders) to about 1 MB (heavy brushing, compressed) |

The record compresses well. Raw originals barely compress, so a raw-based re-editable export
is effectively "raw + JPEG in one file". The setting should say so.

### 4.3 What Prism needs

- **Write (prism-core, export):**
  - An `ExportFormat` option, or a separate `Engine` method, that takes the original bytes
    and appends items. This is a **public Engine API addition**, so it needs owner sign-off.
  - Build the XMP packet (a small hand-written serializer; no new crate needed).
  - **Copy EXIF** from the source. Today's export writes none, which is worth fixing
    regardless.
  - Compress the record. `zstd` or `flate2` would be a **new dependency**. `flate2` is
    small and pure-Rust-capable.
- **Read (prism-core io):** when opening a JPEG, scan its XMP for `prism:Version` and
  `Container:Directory`. Locate items by summing `Item:Length` back from EOF (as Motion
  Photo readers do), check `prism:SourceHash` against the hash of the original bytes, and
  open **the original** as the source with the embedded record. Fall back to the primary
  image if anything is inconsistent.
- **Android app:** a setting (in brief B/C's `Settings`) "Keep edits re-editable in
  exported JPEGs" (off by default), with a size warning for raws. Opening such a file shows
  a choice: "Continue editing (original + edits)" or "Edit this image as a new photo". It
  should import into the library like any other photo (brief C).
- **Tests:** round trip (export → reopen → same record and render). A stripped trailer
  falls back to a plain JPEG. Hash mismatch → plain JPEG. A third-party decoder (`image`
  crate) still decodes the primary. Size cap.

### 4.4 Alternatives worth keeping in mind

- Offer **A (linked)** as a second mode for raws ("link to the original in the library"):
  tiny files, re-editable while the original is on the device. It needs only the `Edit`
  item and `prism:SourceHash`. It is the same container minus the `Original` item, so it
  costs almost nothing extra to support.
- **JPEG XL** with `jbrd` would shrink a JPEG original by about 20 % and has proper boxes.
  Revisit when Android galleries display JXL widely.

---

## 5. Decisions for the owner

1. **Design:** B (self-contained, recommended), A (linked, small), or both (B for JPEG/HEIC
   originals; ask or default to A for raws).
2. **The exported file format is public API:** approve the container layout in §4.1, the
   `prism:` namespace, and the `Original` / `Edit` item semantics and mime type.
3. **Engine API:** approve an export entry point that takes the original bytes (e.g.
   `Engine::export_reeditable(rec, original: &[u8], out)`) and an open path that recognises
   these files.
4. **New dependency** for record compression (`flate2` or `zstd`), or store the JSON
   uncompressed.
5. **Raw originals:** allow embedding (about 35–90 MB files) with a warning, use linked mode
   for raws, or disallow re-editable export for raws.
6. **Big blobs:** the cap on record size, and what happens above it.
7. **Re-open UX:** always continue with the original and edits, or ask each time.
8. **EXIF copy on all exports** (independent of this setting; currently none). Strip GPS by
   default?
