# Re-editable JPEG (non-destructive export), format version 1

With "Re-editable" on (a Settings → Export default, or in the export panel), Prism's exported
JPEG carries the edit record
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

Prism writes the items right after the primary JPEG's EOI, in directory order, with no padding.
A reader finds them from the end of the file. Each item's bytes are followed by its
`Item:Padding` bytes (default 0; the Primary's padding sits between its EOI and item 1), so the
items take the last `sum(Item:Length + Item:Padding)` bytes, Primary padding included, and the
two bytes before them must be `FF D9`.

## XMP

Prism writes one `rdf:Description` holding:

| Property | Value |
| --- | --- |
| `prism:Version` | `1`: this layout |
| `prism:RecordEncoding` | `zstd`: the PrismEdit item is zstd-compressed UTF-8 JSON of `prism_core::edit::EditRecord` (its own `format_version` inside) |
| `prism:SourceId` | the original's content key (below) |
| `Container:Directory` | `rdf:Seq` of `Container:Item`s, in file order |

**Content key**: `photo-<h>-<n>`, where `n` is the file's length in bytes (decimal) and `h`
is the XXH64 hash (seed 0) of the whole file as 16 lowercase hex digits. The empty file is
`photo-ef46db3751d8e999-0`. The library keeps it with each entry. It computes it in the
background at import (and at library load, for entries without one) only for formats that
are linked rather than embedded (raws, TIFF and the like), since only those can be a linked
export's original. Every other photo gets its key when first opened, and any photo's key is
updated each time it is opened. It is also the key the library's edit records are filed under.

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

The reader also accepts the properties in element form, and finds the `prism:` properties and
the `Container:Directory` in any `rdf:Description` of the packet, since tools that rewrite XMP
may move attributes into elements or split one description into several. It trims whitespace
around the `prism:` values.

## Modes

- **Embedded** (a `PrismOriginal` item): opening the file opens that original with the
  record. The file stands alone. The item's content key must equal `prism:SourceId`.
- **Linked** (no `PrismOriginal`): the original is the library photo whose current bytes
  have content key `prism:SourceId`. Prism looks it up by the key each library entry keeps
  (computed at import) and checks it against the bytes it reads. If none matches, the JPEG opens as a plain
  photo and a toast says the original isn't in the library.

In both modes the exported file is a library photo of its own. Its later edits are kept
under its own content key. The record in the file is used until the photo has a kept
record for the same original.

When the file opens as its own JPEG instead (any reading rule below fails, the linked original
is missing, unreadable or changed, or the original or record is unusable), it opens with a
fresh record and a toast says why. A kept record made for the original is not applied to the
JPEG, and it is not overwritten unless the user edits the JPEG, so the edits come back once
the original does.

## Reading rules

A file without `prism:Version` is a plain photo. Otherwise it is opened as a plain JPEG, with a
toast, when any of these hold:

- the XMP isn't UTF-8 or well-formed;
- `prism:Version` is above `1` (the toast says a newer Prism saved it) or isn't a number;
- the encoding isn't `zstd`;
- the first item isn't `Primary`, an item after it has no valid length, or a padding isn't a
  number;
- the lengths and paddings reach past the file or don't end the primary at `FF D9`;
- `PrismEdit` is missing, or `PrismEdit` or `PrismOriginal` appears twice;
- the record isn't one zstd frame within the cap: the frame header's window size or declared
  content size is over 16 MB, or the output passes 16 MB while decoding (decoded block by
  block, so a bomb stops early);
- the record isn't valid JSON of an `EditRecord`, or the engine rejects it (unknown tool,
  newer tool version, unknown param or wrong param type, a blob whose data doesn't match
  its width × height × channels or that is larger than the GPU allows, …);
- the embedded original's content key isn't `prism:SourceId`, or Prism can't decode it (not
  an image, empty, over the decode limit).

A file whose bytes were changed after export (trailing data appended, re-saved by another
app) therefore opens as a plain photo. One exception: an app that strips the XMP and the
trailer but keeps the file otherwise intact leaves a plain photo whose kept record (if the
user had edited the export in Prism) still applies.

## EXIF

Every JPEG export copies the original's EXIF, whether this setting is on or off (the other
formats copy it too, through `crates/prism-android/src/export.rs`):

The EXIF is taken from: a JPEG's APP1 `Exif` segment, a TIFF-based raw's own header, a CR3's
`CMT1/2/4` boxes, a PNG `eXIf` chunk, a WebP `EXIF` chunk (bare TIFF, an `Exif\0\0` prefix
tolerated), or else an `Exif\0\0` block found in the first 1 MB of the file (a RAF's embedded
JPEG, most HEICs' Exif item). A HEIC whose Exif item lies past the first 1 MB exports without
EXIF.

- From a JPEG original, its EXIF block is patched in place, so maker notes keep their offsets:
  Orientation becomes 1, ImageWidth/ImageLength (IFD0) and PixelX/YDimension become the
  export size, and the GPS IFD is emptied and its values zeroed. The IFD1 thumbnail is
  unlinked; its bytes are cut when they end the block and zeroed otherwise (cutting from the
  middle would move data that maker notes point at). A size tag stored as a SHORT keeps its
  value when the export side is over 65 535. "Keep location" keeps the GPS IFD.
- Other originals get a rebuilt block in the source byte order. It holds the IFD0 descriptive
  tags (Make, Model, DateTime, Artist, Copyright, Software, ImageDescription, resolution),
  the Exif IFD without MakerNote or interop pointer, and the GPS IFD.

If the EXIF can't be copied (malformed, or too large for one segment), the export goes ahead
without it and the toast says so.

The embedded original itself is never changed. It stays byte for byte the user's file, its own
EXIF and GPS included, even with "Keep location" off. That setting only controls the EXIF of
the exported image. When it is off and the embedded original has GPS, the export toast says
"The embedded original keeps its location." The original's bytes are read again at export
time and checked against the content key it was opened with. If the file changed or can't
be read, the export is a plain JPEG and the toast says why.

## Limits

- A record whose JSON is over 16 MB is not embedded (the reader's cap is the same 16 MB). The
  export is then a plain JPEG and the toast says why.
- The EXIF and XMP must each fit one APP1 segment (65 533 bytes). An EXIF block too large is
  left out, with a notice.
- Messengers and recompressing uploads strip both the XMP and the trailing items, which
  leaves a normal photo.

## Size overhead

Embedded: the original's size plus the record (a few KB for slider edits). A 12 MP phone JPEG
of about 4 MB therefore yields about 4 MB + the export's own size. Linked: only the record and
about 1 KB of XMP.
