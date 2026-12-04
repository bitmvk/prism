# Re-editable JPEG (non-destructive export), format version 1

With Settings → "Non-destructive export" on, Prism's exported JPEG carries the edit record
and either the original file (JPEG, PNG, HEIC/AVIF, WebP originals) or a link to it (camera
raws and anything else). Any viewer shows the exported image. Prism opens the original with
the edits. Code: `crates/prism-android/src/nd_export.rs` (container) and `exif.rs` (EXIF).
Prism must keep reading every version it ever wrote.

## Layout

```
SOI
APP0  JFIF                      (from the encoder)
APP1  Exif\0\0 + TIFF           the original's EXIF (see below); every export, setting on or off
APP1  http://ns.adobe.com/xap/1.0/\0 + XMP packet   (only when re-editable)
APP2  ICC profile, DQT, SOF, … SOS, scan data       (from the encoder)
EOI   FF D9
[item 1]  PrismOriginal: the original file, byte for byte   (embedded mode only)
[item 2]  PrismEdit: the edit record, JSON compressed as one zstd frame
```

The items follow the primary JPEG's EOI directly, in directory order, with no padding. A
reader finds them from the end of the file: the items take the last `sum(Item:Length)` bytes,
and the two bytes before them must be `FF D9`.

## XMP

One `rdf:Description` holds:

| Property | Value |
| --- | --- |
| `prism:Version` | `1`: this layout |
| `prism:RecordEncoding` | `zstd`: the PrismEdit item is zstd-compressed UTF-8 JSON of `prism_core::edit::EditRecord` (its own `format_version` inside) |
| `prism:SourceId` | the original's content key (below) |
| `Container:Directory` | `rdf:Seq` of `Container:Item`s, in file order |

**Content key**: `photo-<h>-<n>`, where `n` is the file's length in bytes (decimal) and `h`
is the XXH64 hash (seed 0) of the whole file as 16 lowercase hex digits. The empty file is
`photo-ef46db3751d8e999-0`. The library computes it when a photo is imported, keeps it with
the entry, and updates it each time the photo is opened. It is also the key the library's
edit records are filed under.

Each `Container:Item` has `Item:Semantic` and `Item:Mime`. Every item after the first also
has `Item:Length` (bytes, decimal):

| # | `Item:Semantic` | `Item:Mime` | Present |
| --- | --- | --- | --- |
| 0 | `Primary` | `image/jpeg` | always |
| 1 | `PrismOriginal` | the original's type (`image/jpeg`, `image/png`, `image/heic`, `image/avif`, `image/webp`) | embedded mode |
| 2 | `PrismEdit` | `application/zstd` | always |

Namespaces:

- `Container` = `http://ns.google.com/photos/1.0/container/`
- `Item` = `http://ns.google.com/photos/1.0/container/item/` (Google's Motion Photo / Ultra HDR container)
- `prism` = `https://github.com/bitmvk/prism/ns/xmp/1.0/`

`PrismOriginal` and `PrismEdit` are Prism's extensions: Google defines only `Primary`,
`GainMap` and `MotionPhoto`. Other readers skip unknown items. Prism skips unknown
semantics too, so a future `GainMap` item can sit between Primary and Prism's items.

Example (embedded):

```xml
<rdf:Description rdf:about=""
    xmlns:Container="http://ns.google.com/photos/1.0/container/"
    xmlns:Item="http://ns.google.com/photos/1.0/container/item/"
    xmlns:prism="https://github.com/bitmvk/prism/ns/xmp/1.0/"
    prism:Version="1" prism:RecordEncoding="zstd"
    prism:SourceId="photo-3f2a9c0d1e7b4a55-4123456">
  <Container:Directory><rdf:Seq>
    <rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li>
    <rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="PrismOriginal" Item:Mime="image/jpeg" Item:Length="4123456"/></rdf:li>
    <rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="PrismEdit" Item:Mime="application/zstd" Item:Length="1834"/></rdf:li>
  </rdf:Seq></Container:Directory>
</rdf:Description>
```

The reader also accepts the properties in element form, since tools that rewrite XMP may
move attributes into elements.

## Modes

- **Embedded** (a `PrismOriginal` item): opening the file opens that original with the
  record. The file stands alone.
- **Linked** (no `PrismOriginal`): the original is the library photo whose current bytes
  have content key `prism:SourceId`. Prism looks it up by the key each library entry keeps
  (computed at import) and checks it against the bytes it reads. If none matches, the JPEG opens as a plain
  photo and a toast says the original isn't in the library.

In both modes the exported file is a library photo of its own. Its later edits are kept
under its own content key. The record in the file is used until the photo has a kept
record for the same original.

## Reading rules

A file is ignored (opened as a plain JPEG, with a toast) when any of these hold: the XMP isn't
UTF-8 or well-formed, `prism:Version` isn't `1`, the encoding isn't `zstd`, the first item
isn't `Primary`, an item after it has no valid length, the lengths reach past the file or
don't end the primary at `FF D9`, `PrismEdit` is missing or appears twice, or the record
doesn't decompress (capped at 512 MB) or parse. A file whose bytes were changed after export
(trailing data appended, re-saved by another app) therefore opens as a plain photo.

## EXIF

Every export copies the original's EXIF, whether this setting is on or off:

- From a JPEG original, its EXIF block is patched in place, so maker notes keep their offsets:
  Orientation becomes 1, PixelX/YDimension become the export size, the IFD1 thumbnail is
  unlinked and zeroed, and the GPS IFD is emptied and its values zeroed. "Keep location"
  keeps the GPS IFD.
- Other originals (TIFF-based raws, CR3 `CMT1/2/4`, files with an embedded `Exif\0\0` block)
  get a rebuilt block in the source byte order. It holds the IFD0 descriptive tags (Make,
  Model, DateTime, Artist, Copyright, Software, ImageDescription, resolution), the Exif IFD
  without MakerNote or interop pointer, and the GPS IFD.

The embedded original itself is never changed. It stays byte for byte the user's file, its own
EXIF and GPS included, even with "Keep location" off. That setting only controls the EXIF of
the exported image.

## Limits

- A compressed record over 64 MB is not embedded. The export is then a plain JPEG and the
  toast says why.
- The EXIF and XMP must each fit one APP1 segment (65 533 bytes). An EXIF block too large is
  left out, with a notice.
- Messengers and recompressing uploads strip both the XMP and the trailing items, which
  leaves a normal photo.

## Size overhead

Embedded: the original's size plus the record (a few KB for slider edits). A 12 MP phone JPEG
of about 4 MB therefore yields about 4 MB + the export's own size. Linked: only the record and
about 1 KB of XMP.
