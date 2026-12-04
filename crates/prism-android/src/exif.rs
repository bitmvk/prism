//! EXIF for exports: the original photo's EXIF, copied into every exported JPEG.
//!
//! Two steps. When a photo opens, [`extract`] takes its EXIF as a TIFF block (the bytes after
//! `Exif\0\0` in a JPEG's APP1): a JPEG's block as it is, or, for other files (camera raws,
//! CR3, files with an embedded `Exif\0\0` block), one rebuilt from their IFDs. When it is
//! exported, [`for_export`] patches a copy in place: orientation 1 (the export is upright),
//! the export's pixel size, no thumbnail (it would show the unedited photo) and, unless asked
//! to keep it, no GPS.
//!
//! Patching in place keeps everything else byte for byte, maker notes included (they often
//! hold offsets that moving would break). For the same reason a thumbnail is cut off only when
//! its image ends the block (as phones write it); elsewhere its bytes are zeroed, since
//! removing them would move values other entries point at. A size field stored as a SHORT
//! keeps its old value for an export wider than 65535 pixels. A rebuilt block keeps the
//! descriptive IFD0 tags, the Exif IFD without its maker note and the GPS IFD.
//!
//! Where EXIF is found: a JPEG's APP1; a PNG's `eXIf` chunk; a WebP's `EXIF` chunk; a TIFF-based
//! raw's IFDs; a CR3's `CMT` boxes; otherwise the first `Exif\0\0` block in the file's first
//! MB (a RAF's embedded JPEG, the Exif item of most HEICs). A HEIC whose Exif item lies further
//! in is exported without EXIF.
//!
//! Every read is bounds-checked: hostile files give `None` or skip entries, never a panic.

/// EXIF tags this module reads or writes.
mod tag {
    pub const IMAGE_WIDTH: u16 = 0x0100;
    pub const IMAGE_LENGTH: u16 = 0x0101;
    pub const ORIENTATION: u16 = 0x0112;
    pub const THUMB_OFFSET: u16 = 0x0201;
    pub const THUMB_LENGTH: u16 = 0x0202;
    pub const EXIF_IFD: u16 = 0x8769;
    pub const GPS_IFD: u16 = 0x8825;
    pub const INTEROP_IFD: u16 = 0xA005;
    pub const MAKER_NOTE: u16 = 0x927C;
    pub const PIXEL_X: u16 = 0xA002;
    pub const PIXEL_Y: u16 = 0xA003;
}

/// IFD0 tags a rebuilt block keeps (descriptive ones; a raw's IFD0 also describes its image
/// data, which the export does not have).
const IFD0_KEEP: &[u16] = &[
    0x010E, // ImageDescription
    0x010F, // Make
    0x0110, // Model
    0x011A, // XResolution
    0x011B, // YResolution
    0x0128, // ResolutionUnit
    0x0131, // Software
    0x0132, // DateTime
    0x013B, // Artist
    0x8298, // Copyright
];

/// TIFF field types' sizes (types 1–13), `None` for unknown types.
fn type_size(typ: u16) -> Option<u32> {
    Some(match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

/// A read-only view of a TIFF block.
#[derive(Clone, Copy)]
struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

/// One IFD entry, its value located in the block.
#[derive(Clone, Copy, Debug)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    /// Offset and length of its value.
    value: usize,
    len: usize,
}

impl<'a> Tiff<'a> {
    /// The TIFF block at the start of `b`, and its first IFD's offset. Accepts the TIFF magic
    /// and the variants some raws use (Olympus `RO`/`SR`, Panasonic `U`).
    fn new(b: &'a [u8]) -> Option<(Self, usize)> {
        let le = match b.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let t = Tiff { b, le };
        if !matches!(t.u16(2)?, 42 | 0x4F52 | 0x5352 | 0x55) {
            return None;
        }
        Some((t, t.u32(4)? as usize))
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let v: [u8; 2] = self.b.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le {
            u16::from_le_bytes(v)
        } else {
            u16::from_be_bytes(v)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let v: [u8; 4] = self.b.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le {
            u32::from_le_bytes(v)
        } else {
            u32::from_be_bytes(v)
        })
    }

    /// The entries of the IFD at `ifd` whose values lie inside the block, and the offset of
    /// its next-IFD field. `None` when the IFD itself doesn't fit.
    fn ifd(&self, ifd: usize) -> Option<(Vec<Entry>, usize)> {
        let n = self.u16(ifd)? as usize;
        let next = ifd.checked_add(2 + n * 12)?;
        self.b.get(ifd..next.checked_add(4)?)?;
        let entries = (0..n)
            .filter_map(|i| {
                let at = ifd + 2 + i * 12;
                let (tag, typ, count) = (self.u16(at)?, self.u16(at + 2)?, self.u32(at + 4)?);
                let len = (type_size(typ)? as u64).checked_mul(count as u64)?;
                let value = if len <= 4 {
                    at + 8
                } else {
                    self.u32(at + 8)? as usize
                };
                let len = usize::try_from(len).ok()?;
                self.b.get(value..value.checked_add(len)?)?;
                Some(Entry {
                    tag,
                    typ,
                    count,
                    value,
                    len,
                })
            })
            .collect();
        Some((entries, next))
    }

    /// The offset a pointer entry (`EXIF_IFD`, `GPS_IFD`, …) points at.
    fn pointer(&self, entries: &[Entry], tag: u16) -> Option<usize> {
        let e = entries.iter().find(|e| e.tag == tag && e.count == 1)?;
        match e.typ {
            4 | 13 => self.u32(e.value).map(|v| v as usize),
            _ => None,
        }
    }
}

/// The EXIF of the photo file `file` as a TIFF block, or `None` when it has none that can be
/// read. A JPEG's own block is returned as it is; other files' are rebuilt (see the module
/// docs).
pub(crate) fn extract(file: &[u8]) -> Option<Vec<u8>> {
    if file.starts_with(&[0xFF, 0xD8]) {
        return jpeg_exif(file).map(<[u8]>::to_vec);
    }
    if Tiff::new(file).is_some() {
        return rebuild(file, None, None);
    }
    if let Some((cmt1, cmt2, cmt4)) = cr3_blocks(file) {
        return rebuild(cmt1, cmt2, cmt4);
    }
    if let Some(t) = png_exif(file).or_else(|| webp_exif(file)) {
        // Some writers keep the `Exif\0\0` prefix inside the chunk.
        let t = t.strip_prefix(b"Exif\0\0").unwrap_or(t);
        return Tiff::new(t).is_some().then(|| t.to_vec());
    }
    // Containers that carry an `Exif\0\0` block somewhere near the start (an embedded JPEG
    // preview in a RAF, the Exif item of a HEIC).
    let head = &file[..file.len().min(1 << 20)];
    let at = head.windows(6).position(|w| w == b"Exif\0\0")? + 6;
    rebuild(&file[at..], None, None)
}

/// The payload of a PNG's `eXIf` chunk (before the image data).
fn png_exif(file: &[u8]) -> Option<&[u8]> {
    let mut b = file.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    while b.len() >= 12 {
        let len = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
        let kind = &b[4..8];
        let data = b.get(8..8usize.checked_add(len)?)?;
        match kind {
            b"eXIf" => return Some(data),
            b"IDAT" | b"IEND" => return None,
            _ => {}
        }
        b = b.get(len.checked_add(12)?..)?;
    }
    None
}

/// The payload of a WebP's `EXIF` chunk.
fn webp_exif(file: &[u8]) -> Option<&[u8]> {
    if file.get(..4)? != b"RIFF" || file.get(8..12)? != b"WEBP" {
        return None;
    }
    let mut b = &file[12..];
    while b.len() >= 8 {
        let len = u32::from_le_bytes(b[4..8].try_into().ok()?) as usize;
        let data = b.get(8..8usize.checked_add(len)?)?;
        if &b[..4] == b"EXIF" {
            return Some(data);
        }
        // Chunks are padded to an even length.
        b = b.get(len.checked_add(8 + len % 2)?..)?;
    }
    None
}

/// Whether the TIFF block `tiff` has a GPS IFD with any entry.
pub(crate) fn has_gps(tiff: &[u8]) -> bool {
    (|| {
        let (t, first) = Tiff::new(tiff)?;
        let (ifd0, _) = t.ifd(first)?;
        let (gps, _) = t.ifd(t.pointer(&ifd0, tag::GPS_IFD)?)?;
        Some(!gps.is_empty())
    })()
    .unwrap_or(false)
}

/// The TIFF block of a JPEG's EXIF APP1 segment.
pub(crate) fn jpeg_exif(jpeg: &[u8]) -> Option<&[u8]> {
    crate::nd_export::segments(jpeg)
        .find(|s| s.marker == 0xE1 && s.payload(jpeg).starts_with(b"Exif\0\0"))
        .map(|s| &s.payload(jpeg)[6..])
        .filter(|t| Tiff::new(t).is_some())
}

/// A CR3's IFD0, Exif and GPS TIFF blocks.
type Cr3Blocks<'a> = (&'a [u8], Option<&'a [u8]>, Option<&'a [u8]>);

/// The TIFF blocks of a Canon CR3's `CMT1` (IFD0), `CMT2` (Exif IFD) and `CMT4` (GPS IFD)
/// boxes, found in its `moov` box's Canon `uuid` box.
fn cr3_blocks(file: &[u8]) -> Option<Cr3Blocks<'_>> {
    if file.get(4..8)? != b"ftyp" {
        return None;
    }
    let mut found: [Option<&[u8]>; 3] = [None; 3];
    // (bytes, depth); depth bounds the walk on hostile nesting.
    let mut stack = vec![(file, 0u8)];
    while let Some((mut b, depth)) = stack.pop() {
        while b.len() >= 8 {
            let size = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
            let kind: [u8; 4] = b[4..8].try_into().ok()?;
            let (head, size) = match size {
                1 => (
                    16,
                    usize::try_from(u64::from_be_bytes(b.get(8..16)?.try_into().ok()?)).ok()?,
                ),
                0 => (8, b.len()),
                s => (8, s),
            };
            let body = b.get(head..size)?;
            match &kind {
                b"moov" if depth < 3 => stack.push((body, depth + 1)),
                // A uuid box's children start after its 16-byte id.
                b"uuid" if depth < 3 => stack.push((body.get(16..)?, depth + 1)),
                b"CMT1" => found[0] = Some(body),
                b"CMT2" => found[1] = Some(body),
                b"CMT4" => found[2] = Some(body),
                _ => {}
            }
            b = &b[size..];
        }
    }
    Some((found[0]?, found[1], found[2]))
}

/// One rebuilt IFD: `(tag, type, count, value bytes)` in the source's byte order.
type Fields = Vec<(u16, u16, u32, Vec<u8>)>;

/// A TIFF block with IFD0's [`IFD0_KEEP`] tags, the Exif IFD (no maker note, no interop
/// pointer) and the GPS IFD, read from `ifd0`. A CR3 keeps its Exif and GPS IFDs in blocks of
/// their own (`exif`, `gps`). The result is written in `ifd0`'s byte order; a separate block
/// in another byte order is left out.
fn rebuild(ifd0: &[u8], exif: Option<&[u8]>, gps: Option<&[u8]>) -> Option<Vec<u8>> {
    let (t, first) = Tiff::new(ifd0)?;
    let (entries, _) = t.ifd(first)?;
    let copy = |t: &Tiff, entries: &[Entry], keep: &dyn Fn(u16) -> bool| -> Fields {
        entries
            .iter()
            .filter(|e| keep(e.tag))
            .map(|e| {
                (
                    e.tag,
                    e.typ,
                    e.count,
                    t.b[e.value..e.value + e.len].to_vec(),
                )
            })
            .collect()
    };
    // The IFD a pointer in `entries` names, or the first IFD of a block of its own.
    fn sub<'a>(
        t: Tiff<'a>,
        entries: &[Entry],
        own: Option<&'a [u8]>,
        tag: u16,
    ) -> Option<(Tiff<'a>, Vec<Entry>)> {
        match own {
            Some(b) => {
                let (st, first) = Tiff::new(b)?;
                (st.le == t.le).then_some(())?;
                Some((st, st.ifd(first)?.0))
            }
            None => {
                let at = t.pointer(entries, tag)?;
                Some((t, t.ifd(at)?.0))
            }
        }
    }
    let mut main = copy(&t, &entries, &|tag| IFD0_KEEP.contains(&tag));
    let one = if t.le {
        1u16.to_le_bytes()
    } else {
        1u16.to_be_bytes()
    };
    main.push((tag::ORIENTATION, 3, 1, one.to_vec()));
    let exif = sub(t, &entries, exif, tag::EXIF_IFD).map(|(st, e)| {
        copy(&st, &e, &|tag| {
            !matches!(
                tag,
                tag::MAKER_NOTE | tag::INTEROP_IFD | tag::EXIF_IFD | tag::GPS_IFD
            )
        })
    });
    let gps = sub(t, &entries, gps, tag::GPS_IFD).map(|(st, e)| copy(&st, &e, &|_| true));
    Some(write_tiff(t.le, main, exif, gps))
}

/// Writes a TIFF block: IFD0 (`main` plus the sub-IFD pointers), then the Exif IFD (with
/// pixel size fields for [`for_export`] to fill) and the GPS IFD, each IFD followed by its
/// out-of-line values.
fn write_tiff(le: bool, main: Fields, exif: Option<Fields>, gps: Option<Fields>) -> Vec<u8> {
    let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    // Pointers are filled in once their IFD's offset is known.
    let mut ifds = vec![main];
    for (fields, ptr) in [(exif, tag::EXIF_IFD), (gps, tag::GPS_IFD)] {
        if let Some(mut f) = fields {
            if ptr == tag::EXIF_IFD {
                // The export's size goes in later, in place: make sure the fields exist.
                for t in [tag::PIXEL_X, tag::PIXEL_Y] {
                    f.retain(|x| x.0 != t);
                    f.push((t, 4, 1, u32b(0).to_vec()));
                }
            }
            ifds[0].push((ptr, 4, 1, u32b(0).to_vec()));
            ifds.push(f);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(if le { b"II" } else { b"MM" });
    out.extend_from_slice(&u16b(42));
    out.extend_from_slice(&u32b(8));
    // Offsets of each IFD, then of IFD0's pointer values to patch.
    let mut offsets = Vec::new();
    let mut pointer_slots = Vec::new();
    for (i, fields) in ifds.iter_mut().enumerate() {
        fields.sort_by_key(|f| f.0);
        let start = out.len();
        offsets.push(start);
        out.extend_from_slice(&u16b(fields.len() as u16));
        let mut data = start + 2 + fields.len() * 12 + 4;
        let mut tail = Vec::new();
        for (tag, typ, count, value) in fields.iter() {
            out.extend_from_slice(&u16b(*tag));
            out.extend_from_slice(&u16b(*typ));
            out.extend_from_slice(&u32b(*count));
            if i == 0 && matches!(*tag, tag::EXIF_IFD | tag::GPS_IFD) {
                pointer_slots.push((*tag, out.len()));
            }
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&u32b(data as u32));
                tail.extend_from_slice(value);
                if value.len() % 2 == 1 {
                    tail.push(0);
                }
                data += value.len().div_ceil(2) * 2;
            }
        }
        out.extend_from_slice(&u32b(0));
        out.extend_from_slice(&tail);
    }
    // ifds[1..] are the Exif then GPS IFDs, in the order their pointers were pushed.
    let mut sub = offsets[1..].iter();
    for ptr in [tag::EXIF_IFD, tag::GPS_IFD] {
        if let Some(&(_, slot)) = pointer_slots.iter().find(|(t, _)| *t == ptr)
            && let Some(&off) = sub.next()
        {
            out[slot..slot + 4].copy_from_slice(&u32b(off as u32));
        }
    }
    out
}

/// A copy of the TIFF block `tiff` (from [`extract`]) for an export of `width × height`
/// pixels: orientation 1, that pixel size (IFD0's ImageWidth/ImageLength and the Exif IFD's
/// PixelX/YDimension, where present), no thumbnail and, unless `keep_gps`, an empty GPS IFD
/// whose old values are zeroed. `None` when the block can't be read.
pub(crate) fn for_export(tiff: &[u8], width: u32, height: u32, keep_gps: bool) -> Option<Vec<u8>> {
    let (t, first) = Tiff::new(tiff)?;
    let (ifd0, next) = t.ifd(first)?;
    let le = t.le;
    let mut out = tiff.to_vec();
    let put16 = |out: &mut Vec<u8>, at: usize, v: u16| {
        out[at..at + 2].copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() })
    };
    let put32 = |out: &mut Vec<u8>, at: usize, v: u32| {
        out[at..at + 4].copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() })
    };
    // A SHORT or LONG field set to `v` (when it fits its type).
    let set = |out: &mut Vec<u8>, e: &Entry, v: u32| match (e.typ, e.count) {
        (3, 1) if v <= u16::MAX as u32 => put16(out, e.value, v as u16),
        (4, 1) => put32(out, e.value, v),
        _ => {}
    };
    for e in &ifd0 {
        match e.tag {
            tag::ORIENTATION => set(&mut out, e, 1),
            tag::IMAGE_WIDTH => set(&mut out, e, width),
            tag::IMAGE_LENGTH => set(&mut out, e, height),
            _ => {}
        }
    }
    // Where to cut the block: a thumbnail that ends it.
    let mut cut = None;
    // IFD1 holds the thumbnail: unlink it and blank its image.
    if let Some(ifd1) = t.u32(next).filter(|&o| o != 0) {
        if let Some((e1, _)) = t.ifd(ifd1 as usize) {
            let get = |tag| {
                e1.iter()
                    .find(|e| e.tag == tag && e.typ == 4 && e.count == 1)
            };
            if let (Some(o), Some(l)) = (get(tag::THUMB_OFFSET), get(tag::THUMB_LENGTH)) {
                let (o, l) = (t.u32(o.value)? as usize, t.u32(l.value)? as usize);
                if let Some(end) = o.checked_add(l).filter(|&end| end <= out.len()) {
                    out[o..end].fill(0);
                    if end == out.len() && o >= 8 {
                        cut = Some(o);
                    }
                }
            }
        }
        put32(&mut out, next, 0);
    }
    if let Some((exif, _)) = t.pointer(&ifd0, tag::EXIF_IFD).and_then(|at| t.ifd(at)) {
        for e in &exif {
            match e.tag {
                tag::PIXEL_X => set(&mut out, e, width),
                tag::PIXEL_Y => set(&mut out, e, height),
                _ => {}
            }
        }
    }
    if !keep_gps
        && let Some(at) = t.pointer(&ifd0, tag::GPS_IFD)
        && let Some((gps, gnext)) = t.ifd(at)
    {
        for e in &gps {
            out[e.value..e.value + e.len].fill(0);
        }
        out[at..gnext + 4].fill(0);
    }
    if let Some(cut) = cut {
        out.truncate(cut);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A little-endian EXIF block: IFD0 (Make, Orientation 6), an Exif IFD (DateTimeOriginal,
    /// pixel size, a maker note), a GPS IFD (latitude) and an IFD1 thumbnail.
    pub(crate) fn sample_tiff() -> Vec<u8> {
        let mut main: Fields = vec![
            (0x010F, 2, 6, b"Canon\0".to_vec()),
            (tag::ORIENTATION, 3, 1, vec![6, 0]),
        ];
        main.sort_by_key(|f| f.0);
        let exif: Fields = vec![
            (0x9003, 2, 20, b"2026:12:04 10:00:00\0".to_vec()),
            (tag::MAKER_NOTE, 7, 8, b"MAKERNOT".to_vec()),
        ];
        let gps: Fields = vec![(
            0x0002,
            5,
            3,
            [48u32, 1, 51, 1, 0, 1]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        )];
        let mut t = write_tiff(true, main, Some(exif), Some(gps));
        // An IFD1 with a 4-byte "thumbnail", linked from IFD0.
        let ifd1 = t.len();
        let thumb = ifd1 + 2 + 2 * 12 + 4;
        t.extend_from_slice(&2u16.to_le_bytes());
        for (tag, v) in [(tag::THUMB_OFFSET, thumb as u32), (tag::THUMB_LENGTH, 4)] {
            t.extend_from_slice(&tag.to_le_bytes());
            t.extend_from_slice(&4u16.to_le_bytes());
            t.extend_from_slice(&1u32.to_le_bytes());
            t.extend_from_slice(&v.to_le_bytes());
        }
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xD9]);
        let (tt, first) = Tiff::new(&t).unwrap();
        let (_, next) = tt.ifd(first).unwrap();
        t[next..next + 4].copy_from_slice(&(ifd1 as u32).to_le_bytes());
        t
    }

    /// The value bytes of `tag` in IFD0 (`sub` = None) or the sub-IFD `sub` points at.
    pub(crate) fn field(tiff: &[u8], sub: Option<u16>, tag: u16) -> Option<Vec<u8>> {
        let (t, first) = Tiff::new(tiff)?;
        let (mut e, _) = t.ifd(first)?;
        if let Some(sub) = sub {
            e = t.ifd(t.pointer(&e, sub)?)?.0;
        }
        let e = e.iter().find(|e| e.tag == tag)?;
        Some(tiff[e.value..e.value + e.len].to_vec())
    }

    #[test]
    fn an_export_is_upright_sized_without_thumbnail_or_gps_and_keeps_the_rest() {
        let t = sample_tiff();
        assert_eq!(field(&t, None, tag::ORIENTATION).unwrap(), [6, 0]);
        let out = for_export(&t, 4000, 3000, false).unwrap();
        assert_eq!(
            out.len(),
            t.len() - 4,
            "patched in place, the trailing thumbnail cut"
        );
        assert_eq!(field(&out, None, tag::ORIENTATION).unwrap(), [1, 0]);
        assert_eq!(field(&out, None, 0x010F).unwrap(), b"Canon\0");
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), 0x9003).unwrap(),
            b"2026:12:04 10:00:00\0"
        );
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), tag::MAKER_NOTE).unwrap(),
            b"MAKERNOT"
        );
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), tag::PIXEL_X).unwrap(),
            4000u32.to_le_bytes()
        );
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), tag::PIXEL_Y).unwrap(),
            3000u32.to_le_bytes()
        );
        assert!(
            field(&out, Some(tag::GPS_IFD), 0x0002).is_none(),
            "GPS gone"
        );
        assert!(
            !out.windows(4).any(|w| w == [0xFF, 0xD8, 0xFF, 0xD9]),
            "thumbnail blanked"
        );
        let (tt, first) = Tiff::new(&out).unwrap();
        assert_eq!(tt.u32(tt.ifd(first).unwrap().1), Some(0), "no IFD1");

        let kept = for_export(&t, 10, 10, true).unwrap();
        assert!(field(&kept, Some(tag::GPS_IFD), 0x0002).is_some());
    }

    #[test]
    fn a_raw_tiff_is_rebuilt_with_descriptive_tags_only() {
        // A "raw": IFD0 with image-data tags next to Make, plus Exif and GPS IFDs.
        let main: Fields = vec![
            (0x010F, 2, 6, b"Nikon\0".to_vec()),
            (0x0111, 4, 1, 1234u32.to_be_bytes().to_vec()), // StripOffsets
            (tag::ORIENTATION, 3, 1, 8u16.to_be_bytes().to_vec()),
        ];
        let exif: Fields = vec![
            (
                0x829A,
                5,
                1,
                [1u32, 250].iter().flat_map(|v| v.to_be_bytes()).collect(),
            ),
            (tag::MAKER_NOTE, 7, 6, b"NIKON\0".to_vec()),
        ];
        let gps: Fields = vec![(0x0001, 2, 2, b"N\0".to_vec())];
        let raw = write_tiff(false, main, Some(exif), Some(gps));
        let t = extract(&raw).unwrap();
        assert!(t.starts_with(b"MM"));
        assert_eq!(field(&t, None, 0x010F).unwrap(), b"Nikon\0");
        assert!(field(&t, None, 0x0111).is_none(), "no image-data tags");
        assert_eq!(
            field(&t, None, tag::ORIENTATION).unwrap(),
            1u16.to_be_bytes()
        );
        assert!(field(&t, Some(tag::EXIF_IFD), 0x829A).is_some());
        assert!(field(&t, Some(tag::EXIF_IFD), tag::MAKER_NOTE).is_none());
        assert!(field(&t, Some(tag::GPS_IFD), 0x0001).is_some());
        let out = for_export(&t, 6000, 4000, false).unwrap();
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), tag::PIXEL_X).unwrap(),
            6000u32.to_be_bytes()
        );
        assert!(field(&out, Some(tag::GPS_IFD), 0x0001).is_none());
    }

    #[test]
    fn hostile_blocks_never_panic() {
        let t = sample_tiff();
        for cut in 0..t.len() {
            let _ = for_export(&t[..cut], 1, 1, false);
            let _ = extract(&t[..cut]);
        }
        // Offsets pointing anywhere.
        for i in 0..t.len() {
            let mut bad = t.clone();
            bad[i] = 0xFF;
            let _ = for_export(&bad, 1, 1, false);
            let _ = extract(&bad);
        }
        assert!(extract(b"not an image").is_none());
    }

    #[test]
    fn png_webp_and_cr3_exif_is_found() {
        let t = sample_tiff();
        assert!(has_gps(&t));
        // PNG: signature, IHDR, eXIf (bare TIFF), IEND.
        let chunk = |kind: &[u8], data: &[u8]| {
            let mut c = (data.len() as u32).to_be_bytes().to_vec();
            c.extend_from_slice(kind);
            c.extend_from_slice(data);
            c.extend_from_slice(&[0; 4]);
            c
        };
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &[0; 13]));
        png.extend(chunk(b"eXIf", &t));
        png.extend(chunk(b"IEND", &[]));
        assert_eq!(extract(&png).unwrap(), t);
        // WebP: RIFF header, an odd-sized chunk (padded), then EXIF with the Exif prefix.
        let mut body = b"WEBP".to_vec();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&3u32.to_le_bytes());
        body.extend_from_slice(&[0, 0, 0, 0]);
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(&t);
        body.extend_from_slice(b"EXIF");
        body.extend_from_slice(&(exif.len() as u32).to_le_bytes());
        body.extend_from_slice(&exif);
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&(body.len() as u32).to_le_bytes());
        webp.extend_from_slice(&body);
        assert_eq!(extract(&webp).unwrap(), t);
        // CR3: ftyp, then moov > Canon uuid > CMT1 (IFD0), CMT2 (Exif IFD), CMT4 (GPS IFD).
        let bx = |kind: &[u8], body: &[u8]| {
            let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            b.extend_from_slice(kind);
            b.extend_from_slice(body);
            b
        };
        let cmt1 = write_tiff(true, vec![(0x0110, 2, 4, b"R5\0\0".to_vec())], None, None);
        let cmt2 = write_tiff(
            true,
            vec![(
                0x829A,
                5,
                1,
                [1u32, 100].iter().flat_map(|v| v.to_le_bytes()).collect(),
            )],
            None,
            None,
        );
        let cmt4 = write_tiff(true, vec![(0x0001, 2, 2, b"S\0".to_vec())], None, None);
        let mut uuid = vec![0x85; 16];
        uuid.extend(bx(b"CMT1", &cmt1));
        uuid.extend(bx(b"CMT2", &cmt2));
        uuid.extend(bx(b"CMT4", &cmt4));
        let mut cr3 = bx(b"ftyp", b"crx \0\0\0\x01");
        cr3.extend(bx(b"moov", &bx(b"uuid", &uuid)));
        let out = extract(&cr3).unwrap();
        assert_eq!(field(&out, None, 0x0110).unwrap(), b"R5\0\0");
        assert!(field(&out, Some(tag::EXIF_IFD), 0x829A).is_some());
        assert_eq!(field(&out, Some(tag::GPS_IFD), 0x0001).unwrap(), b"S\0");
    }

    #[test]
    fn ifd0_image_size_follows_the_export() {
        let main: Fields = vec![
            (tag::IMAGE_WIDTH, 3, 1, 640u16.to_le_bytes().to_vec()),
            (tag::IMAGE_LENGTH, 4, 1, 480u32.to_le_bytes().to_vec()),
        ];
        let t = write_tiff(true, main, None, None);
        let out = for_export(&t, 4000, 3000, false).unwrap();
        assert_eq!(
            field(&out, None, tag::IMAGE_WIDTH).unwrap(),
            4000u16.to_le_bytes()
        );
        assert_eq!(
            field(&out, None, tag::IMAGE_LENGTH).unwrap(),
            3000u32.to_le_bytes()
        );
        assert!(!has_gps(&out));
    }
}
