use crate::jpeg::{EXIF_APP1_HEADER, marker as jpeg_marker};

mod tag {
    pub const NEW_SUBFILE_TYPE: u16 = 0x00FE;
    pub const IMAGE_WIDTH: u16 = 0x0100;
    pub const IMAGE_LENGTH: u16 = 0x0101;
    pub const ORIENTATION: u16 = 0x0112;
    pub const SUB_IFDS: u16 = 0x014A;
    pub const THUMB_OFFSET: u16 = 0x0201;
    pub const THUMB_LENGTH: u16 = 0x0202;
    pub const EXIF_IFD: u16 = 0x8769;
    pub const GPS_IFD: u16 = 0x8825;
    pub const INTEROP_IFD: u16 = 0xA005;
    pub const MAKER_NOTE: u16 = 0x927C;
    pub const PIXEL_X: u16 = 0xA002;
    pub const PIXEL_Y: u16 = 0xA003;
    pub const IMAGE_DESCRIPTION: u16 = 0x010E;
    pub const MAKE: u16 = 0x010F;
    pub const MODEL: u16 = 0x0110;
    pub const X_RESOLUTION: u16 = 0x011A;
    pub const Y_RESOLUTION: u16 = 0x011B;
    pub const RESOLUTION_UNIT: u16 = 0x0128;
    pub const SOFTWARE: u16 = 0x0131;
    pub const DATE_TIME: u16 = 0x0132;
    pub const ARTIST: u16 = 0x013B;
    pub const COPYRIGHT: u16 = 0x8298;
    pub const DEFAULT_CROP_SIZE: u16 = 0xC620;
}

mod field_type {
    pub const SHORT: u16 = 3;
    pub const LONG: u16 = 4;
    pub const RATIONAL: u16 = 5;
    pub const IFD: u16 = 13;
}

mod tiff_magic {
    pub const STANDARD: u16 = 42;
    pub const OLYMPUS_RO: u16 = 0x4F52;
    pub const OLYMPUS_SR: u16 = 0x5352;
    pub const PANASONIC_RW2: u16 = 0x55;
}

const TIFF_HEADER_BYTES: usize = 8;
const IFD_COUNT_BYTES: usize = 2;
const IFD_ENTRY_BYTES: usize = 12;
const NEXT_IFD_OFFSET_BYTES: usize = 4;
const INLINE_VALUE_MAX_BYTES: usize = 4;
const EXIF_SEARCH_WINDOW_BYTES: usize = 1 << 20;
const MAX_CR3_BOX_DEPTH: u8 = 3;
const UUID_BOX_ID_BYTES: usize = 16;

const IFD0_DESCRIPTIVE_TAGS: &[u16] = &[
    tag::IMAGE_DESCRIPTION,
    tag::MAKE,
    tag::MODEL,
    tag::X_RESOLUTION,
    tag::Y_RESOLUTION,
    tag::RESOLUTION_UNIT,
    tag::SOFTWARE,
    tag::DATE_TIME,
    tag::ARTIST,
    tag::COPYRIGHT,
];

fn type_size(typ: u16) -> Option<u32> {
    Some(match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

#[derive(Clone, Debug)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    value: std::ops::Range<usize>,
}

impl<'a> Tiff<'a> {
    fn new(b: &'a [u8]) -> Option<(Self, usize)> {
        let le = match b.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let t = Tiff { b, le };
        if !matches!(
            t.u16(2)?,
            tiff_magic::STANDARD
                | tiff_magic::OLYMPUS_RO
                | tiff_magic::OLYMPUS_SR
                | tiff_magic::PANASONIC_RW2
        ) {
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

    fn ifd(&self, ifd: usize) -> Option<(Vec<Entry>, usize)> {
        let n = self.u16(ifd)? as usize;
        let next = ifd.checked_add(IFD_COUNT_BYTES + n * IFD_ENTRY_BYTES)?;
        self.b.get(ifd..next.checked_add(NEXT_IFD_OFFSET_BYTES)?)?;
        let entries = (0..n)
            .filter_map(|i| {
                let at = ifd + IFD_COUNT_BYTES + i * IFD_ENTRY_BYTES;
                let (tag, typ, count) = (self.u16(at)?, self.u16(at + 2)?, self.u32(at + 4)?);
                let len = (type_size(typ)? as u64).checked_mul(count as u64)?;
                let value = if len <= INLINE_VALUE_MAX_BYTES as u64 {
                    at + 8
                } else {
                    self.u32(at + 8)? as usize
                };
                let len = usize::try_from(len).ok()?;
                let end = value.checked_add(len)?;
                self.b.get(value..end)?;
                Some(Entry {
                    tag,
                    typ,
                    count,
                    value: value..end,
                })
            })
            .collect();
        Some((entries, next))
    }

    fn pointer(&self, entries: &[Entry], tag: u16) -> Option<usize> {
        let e = entries.iter().find(|e| e.tag == tag && e.count == 1)?;
        match e.typ {
            field_type::LONG | field_type::IFD => self.u32(e.value.start).map(|v| v as usize),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Shot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) taken: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) make: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lens: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exposure: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) f_number: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) iso: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) focal_mm: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pixels: Option<(u32, u32)>,
}

mod shot_tag {
    pub const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub const LENS_MODEL: u16 = 0xA434;
    pub const EXPOSURE_TIME: u16 = 0x829A;
    pub const F_NUMBER: u16 = 0x829D;
    pub const ISO: u16 = 0x8827;
    pub const FOCAL_LENGTH: u16 = 0x920A;
}

pub(crate) fn shot(tiff: &[u8]) -> Option<Shot> {
    let (t, first) = Tiff::new(tiff)?;
    let (ifd0, _) = t.ifd(first)?;
    let exif = t
        .pointer(&ifd0, tag::EXIF_IFD)
        .and_then(|at| t.ifd(at))
        .map(|(e, _)| e)
        .unwrap_or_default();
    let find = |es: &[Entry], tag: u16| es.iter().find(|e| e.tag == tag).cloned();
    let ascii = |es: &[Entry], tag: u16| {
        let e = find(es, tag)?;
        let s = String::from_utf8_lossy(&tiff[e.value.clone()]);
        let s = s.trim_end_matches('\0').trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let rational = |es: &[Entry], tag: u16| {
        let e = find(es, tag).filter(|e| matches!(e.typ, 5 | 10))?;
        Some((t.u32(e.value.start)?, t.u32(e.value.start + 4)?)).filter(|(_, d)| *d != 0)
    };
    let whole = |es: &[Entry], tag: u16| {
        let e = find(es, tag)?;
        match e.typ {
            field_type::SHORT => t.u16(e.value.start).map(u32::from),
            field_type::LONG => t.u32(e.value.start),
            _ => None,
        }
    };
    let ratio = |r: Option<(u32, u32)>| r.map(|(n, d)| n as f32 / d as f32);
    Some(Shot {
        taken: ascii(&exif, shot_tag::DATE_TIME_ORIGINAL).or_else(|| ascii(&ifd0, tag::DATE_TIME)),
        make: ascii(&ifd0, tag::MAKE),
        model: ascii(&ifd0, tag::MODEL),
        lens: ascii(&exif, shot_tag::LENS_MODEL),
        exposure: rational(&exif, shot_tag::EXPOSURE_TIME),
        f_number: ratio(rational(&exif, shot_tag::F_NUMBER)),
        iso: whole(&exif, shot_tag::ISO),
        focal_mm: ratio(rational(&exif, shot_tag::FOCAL_LENGTH)),
        pixels: whole(&exif, tag::PIXEL_X).zip(whole(&exif, tag::PIXEL_Y)),
    })
}

pub(crate) fn ifd0_orientation(tiff: &[u8]) -> Option<u16> {
    let (t, first) = Tiff::new(tiff)?;
    let (ifd0, _) = t.ifd(first)?;
    orientation_of(&t, &ifd0)
}

const MAX_TIFF_IFDS_SCANNED: usize = 16;

fn orientation_of(t: &Tiff<'_>, entries: &[Entry]) -> Option<u16> {
    let e = entries
        .iter()
        .find(|e| e.tag == tag::ORIENTATION && e.typ == field_type::SHORT)?;
    t.u16(e.value.start)
}

fn whole_of(t: &Tiff<'_>, entries: &[Entry], tag: u16) -> Option<u32> {
    let e = entries.iter().find(|e| e.tag == tag)?;
    match e.typ {
        field_type::SHORT => t.u16(e.value.start).map(u32::from),
        field_type::LONG => t.u32(e.value.start),
        _ => None,
    }
}

fn two_positive_f32s(t: &Tiff<'_>, entries: &[Entry], tag: u16) -> Option<(f32, f32)> {
    let e = entries.iter().find(|e| e.tag == tag && e.count == 2)?;
    let pair = match e.typ {
        field_type::SHORT => (
            t.u16(e.value.start)? as f32,
            t.u16(e.value.start + 2)? as f32,
        ),
        field_type::LONG => (
            t.u32(e.value.start)? as f32,
            t.u32(e.value.start + 4)? as f32,
        ),
        field_type::RATIONAL => {
            let n0 = t.u32(e.value.start)?;
            let d0 = t.u32(e.value.start + 4)?;
            let n1 = t.u32(e.value.start + 8)?;
            let d1 = t.u32(e.value.start + 12)?;
            if d0 == 0 || d1 == 0 {
                return None;
            }
            (n0 as f32 / d0 as f32, n1 as f32 / d1 as f32)
        }
        _ => return None,
    };
    (pair.0 > 0.0 && pair.1 > 0.0).then_some(pair)
}

fn sub_ifd_offsets(t: &Tiff<'_>, entries: &[Entry]) -> Vec<usize> {
    let Some(e) = entries
        .iter()
        .find(|e| e.tag == tag::SUB_IFDS && matches!(e.typ, field_type::LONG | field_type::IFD))
    else {
        return Vec::new();
    };
    let count = (e.count as usize).min(MAX_TIFF_IFDS_SCANNED);
    (0..count)
        .filter_map(|i| t.u32(e.value.start + i * 4).map(|v| v as usize))
        .collect()
}

pub(crate) fn tiff_raw_aspect(tiff: &[u8]) -> Option<f32> {
    let (t, first) = Tiff::new(tiff)?;
    let mut visited = Vec::with_capacity(MAX_TIFF_IFDS_SCANNED);
    let mut queue = std::collections::VecDeque::from([first]);
    let mut root_orientation = None;
    let mut best_full: Option<(f32, f32, Option<u16>)> = None;
    let mut best_any: Option<(f32, f32, Option<u16>)> = None;
    let mut had_out_of_bounds_sub_ifd = false;
    while let Some(at) = queue.pop_front() {
        if visited.len() >= MAX_TIFF_IFDS_SCANNED || visited.contains(&at) {
            continue;
        }
        visited.push(at);
        let Some((entries, next_ptr)) = t.ifd(at) else {
            continue;
        };
        let ori = orientation_of(&t, &entries);
        if at == first {
            root_orientation = ori;
        }
        for sub in sub_ifd_offsets(&t, &entries) {
            if sub >= tiff.len() {
                had_out_of_bounds_sub_ifd = true;
            } else {
                queue.push_back(sub);
            }
        }
        if let Some(next) = t.u32(next_ptr).filter(|&n| n != 0) {
            queue.push_back(next as usize);
        }
        let dims = two_positive_f32s(&t, &entries, tag::DEFAULT_CROP_SIZE).or_else(|| {
            let w = whole_of(&t, &entries, tag::IMAGE_WIDTH)?;
            let h = whole_of(&t, &entries, tag::IMAGE_LENGTH)?;
            (w > 0 && h > 0).then_some((w as f32, h as f32))
        });
        let Some((w, h)) = dims else {
            continue;
        };
        let area = w * h;
        if best_any.is_none_or(|(bw, bh, _)| area > bw * bh) {
            best_any = Some((w, h, ori));
        }
        if whole_of(&t, &entries, tag::NEW_SUBFILE_TYPE) == Some(0)
            && best_full.is_none_or(|(bw, bh, _)| area > bw * bh)
        {
            best_full = Some((w, h, ori));
        }
    }
    let (w, h, ifd_ori) = match best_full {
        Some(full) => full,
        None if had_out_of_bounds_sub_ifd => return None,
        None => best_any?,
    };
    let orientation = root_orientation.or(ifd_ori).unwrap_or(1);
    let (w, h) = match orientation {
        5..=8 => (h, w),
        _ => (w, h),
    };
    Some(w / h)
}

pub(crate) fn extract(file: &[u8]) -> Option<Vec<u8>> {
    if file.starts_with(&jpeg_marker::SOI) {
        return jpeg_exif(file).map(<[u8]>::to_vec);
    }
    if Tiff::new(file).is_some() {
        return rebuild(file, None, None);
    }
    if let Some(cr3) = cr3_blocks(file) {
        return rebuild(cr3.ifd0, cr3.exif_ifd, cr3.gps_ifd);
    }
    if let Some(t) = png_exif(file).or_else(|| webp_exif(file)) {
        let t = t.strip_prefix(EXIF_APP1_HEADER).unwrap_or(t);
        return Tiff::new(t).is_some().then(|| t.to_vec());
    }
    rebuild(exif_block_near_start(file)?, None, None)
}

fn exif_block_near_start(file: &[u8]) -> Option<&[u8]> {
    let head = &file[..file.len().min(EXIF_SEARCH_WINDOW_BYTES)];
    let at = head
        .windows(EXIF_APP1_HEADER.len())
        .position(|w| w == EXIF_APP1_HEADER)?
        + EXIF_APP1_HEADER.len();
    Some(&file[at..])
}

fn riff_chunk_padded_len(len: usize) -> Option<usize> {
    len.checked_add(len % 2)
}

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
        b = b.get(riff_chunk_padded_len(len)?.checked_add(8)?..)?;
    }
    None
}

pub(crate) fn jpeg_exif(jpeg: &[u8]) -> Option<&[u8]> {
    crate::jpeg::header_segments_before_sos(jpeg)
        .find(|s| {
            s.marker == jpeg_marker::APP1_CODE && s.payload(jpeg).starts_with(EXIF_APP1_HEADER)
        })
        .map(|s| &s.payload(jpeg)[EXIF_APP1_HEADER.len()..])
        .filter(|t| Tiff::new(t).is_some())
}

struct Cr3Blocks<'a> {
    ifd0: &'a [u8],
    exif_ifd: Option<&'a [u8]>,
    gps_ifd: Option<&'a [u8]>,
}

fn cr3_blocks(file: &[u8]) -> Option<Cr3Blocks<'_>> {
    if file.get(4..8)? != b"ftyp" {
        return None;
    }
    let mut found: [Option<&[u8]>; 3] = [None; 3];
    let mut stack: Vec<(&[u8], u8)> = vec![(file, 0)];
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
                b"moov" if depth < MAX_CR3_BOX_DEPTH => stack.push((body, depth + 1)),
                b"uuid" if depth < MAX_CR3_BOX_DEPTH => {
                    stack.push((body.get(UUID_BOX_ID_BYTES..)?, depth + 1))
                }
                b"CMT1" => found[0] = Some(body),
                b"CMT2" => found[1] = Some(body),
                b"CMT4" => found[2] = Some(body),
                _ => {}
            }
            b = &b[size..];
        }
    }
    Some(Cr3Blocks {
        ifd0: found[0]?,
        exif_ifd: found[1],
        gps_ifd: found[2],
    })
}

type Tag = u16;
type FieldType = u16;
type Count = u32;
type ValueBytesInSourceOrder = Vec<u8>;
type Fields = Vec<(Tag, FieldType, Count, ValueBytesInSourceOrder)>;

fn rebuild(ifd0: &[u8], exif: Option<&[u8]>, gps: Option<&[u8]>) -> Option<Vec<u8>> {
    let (t, first) = Tiff::new(ifd0)?;
    let (entries, _) = t.ifd(first)?;
    let copy = |t: &Tiff, entries: &[Entry], keep: &dyn Fn(u16) -> bool| -> Fields {
        entries
            .iter()
            .filter(|e| keep(e.tag))
            .map(|e| (e.tag, e.typ, e.count, t.b[e.value.clone()].to_vec()))
            .collect()
    };
    fn pointed_or_own_block_ifd<'a>(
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
    let mut main = copy(&t, &entries, &|tag| IFD0_DESCRIPTIVE_TAGS.contains(&tag));
    let one = if t.le {
        1u16.to_le_bytes()
    } else {
        1u16.to_be_bytes()
    };
    main.push((tag::ORIENTATION, field_type::SHORT, 1, one.to_vec()));
    let exif = pointed_or_own_block_ifd(t, &entries, exif, tag::EXIF_IFD).map(|(st, e)| {
        copy(&st, &e, &|tag| {
            !matches!(
                tag,
                tag::MAKER_NOTE | tag::INTEROP_IFD | tag::EXIF_IFD | tag::GPS_IFD
            )
        })
    });
    let gps = pointed_or_own_block_ifd(t, &entries, gps, tag::GPS_IFD)
        .map(|(st, e)| copy(&st, &e, &|_| true));
    Some(write_tiff(t.le, main, exif, gps))
}

fn write_tiff(le: bool, main: Fields, exif: Option<Fields>, gps: Option<Fields>) -> Vec<u8> {
    let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let placeholder_offset = u32b(0).to_vec();
    let mut ifds = vec![main];
    for (fields, ptr) in [(exif, tag::EXIF_IFD), (gps, tag::GPS_IFD)] {
        if let Some(mut f) = fields {
            if ptr == tag::EXIF_IFD {
                add_zero_pixel_size_fields(&mut f, le);
            }
            ifds[0].push((ptr, field_type::LONG, 1, placeholder_offset.clone()));
            ifds.push(f);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(if le { b"II" } else { b"MM" });
    out.extend_from_slice(&u16b(tiff_magic::STANDARD));
    out.extend_from_slice(&u32b(TIFF_HEADER_BYTES as u32));
    let mut ifd_offsets = Vec::new();
    let mut ifd0_pointer_value_offsets = Vec::new();
    for (i, fields) in ifds.iter_mut().enumerate() {
        fields.sort_by_key(|f| f.0);
        let start = out.len();
        ifd_offsets.push(start);
        out.extend_from_slice(&u16b(fields.len() as u16));
        let mut data =
            start + IFD_COUNT_BYTES + fields.len() * IFD_ENTRY_BYTES + NEXT_IFD_OFFSET_BYTES;
        let mut tail = Vec::new();
        for (tag, typ, count, value) in fields.iter() {
            out.extend_from_slice(&u16b(*tag));
            out.extend_from_slice(&u16b(*typ));
            out.extend_from_slice(&u32b(*count));
            if i == 0 && matches!(*tag, tag::EXIF_IFD | tag::GPS_IFD) {
                ifd0_pointer_value_offsets.push((*tag, out.len()));
            }
            if value.len() <= INLINE_VALUE_MAX_BYTES {
                let mut v = value.clone();
                v.resize(INLINE_VALUE_MAX_BYTES, 0);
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
    let mut exif_then_gps_ifd_offsets = ifd_offsets[1..].iter();
    for ptr in [tag::EXIF_IFD, tag::GPS_IFD] {
        if let Some(&(_, slot)) = ifd0_pointer_value_offsets.iter().find(|(t, _)| *t == ptr)
            && let Some(&off) = exif_then_gps_ifd_offsets.next()
        {
            out[slot..slot + 4].copy_from_slice(&u32b(off as u32));
        }
    }
    out
}

fn add_zero_pixel_size_fields(exif_ifd: &mut Fields, le: bool) {
    let zero = if le {
        0u32.to_le_bytes()
    } else {
        0u32.to_be_bytes()
    };
    for t in [tag::PIXEL_X, tag::PIXEL_Y] {
        exif_ifd.retain(|x| x.0 != t);
        exif_ifd.push((t, field_type::LONG, 1, zero.to_vec()));
    }
}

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
    let set_if_it_fits = |out: &mut Vec<u8>, e: &Entry, v: u32| match (e.typ, e.count) {
        (field_type::SHORT, 1) if v <= u16::MAX as u32 => put16(out, e.value.start, v as u16),
        (field_type::LONG, 1) => put32(out, e.value.start, v),
        _ => {}
    };
    for e in &ifd0 {
        match e.tag {
            tag::ORIENTATION => set_if_it_fits(&mut out, e, 1),
            tag::IMAGE_WIDTH => set_if_it_fits(&mut out, e, width),
            tag::IMAGE_LENGTH => set_if_it_fits(&mut out, e, height),
            _ => {}
        }
    }
    let mut trailing_thumbnail_start = None;
    if let Some(ifd1) = t.u32(next).filter(|&o| o != 0) {
        if let Some((e1, _)) = t.ifd(ifd1 as usize) {
            let get = |tag| {
                e1.iter()
                    .find(|e| e.tag == tag && e.typ == field_type::LONG && e.count == 1)
            };
            if let (Some(o), Some(l)) = (get(tag::THUMB_OFFSET), get(tag::THUMB_LENGTH)) {
                let (o, l) = (
                    t.u32(o.value.start)? as usize,
                    t.u32(l.value.start)? as usize,
                );
                if let Some(end) = o.checked_add(l).filter(|&end| end <= out.len()) {
                    out[o..end].fill(0);
                    if end == out.len() && o >= TIFF_HEADER_BYTES {
                        trailing_thumbnail_start = Some(o);
                    }
                }
            }
        }
        put32(&mut out, next, 0);
    }
    if let Some((exif, _)) = t.pointer(&ifd0, tag::EXIF_IFD).and_then(|at| t.ifd(at)) {
        for e in &exif {
            match e.tag {
                tag::PIXEL_X => set_if_it_fits(&mut out, e, width),
                tag::PIXEL_Y => set_if_it_fits(&mut out, e, height),
                _ => {}
            }
        }
    }
    if !keep_gps
        && let Some(at) = t.pointer(&ifd0, tag::GPS_IFD)
        && let Some((gps, gnext)) = t.ifd(at)
    {
        for e in &gps {
            out[e.value.clone()].fill(0);
        }
        out[at..gnext + NEXT_IFD_OFFSET_BYTES].fill(0);
    }
    if let Some(cut) = trailing_thumbnail_start {
        out.truncate(cut);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn has_gps(tiff: &[u8]) -> bool {
        (|| {
            let (t, first) = Tiff::new(tiff)?;
            let (ifd0, _) = t.ifd(first)?;
            let (gps, _) = t.ifd(t.pointer(&ifd0, tag::GPS_IFD)?)?;
            Some(!gps.is_empty())
        })()
        .unwrap_or(false)
    }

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

    pub(crate) fn field(tiff: &[u8], sub: Option<u16>, tag: u16) -> Option<Vec<u8>> {
        let (t, first) = Tiff::new(tiff)?;
        let (mut e, _) = t.ifd(first)?;
        if let Some(sub) = sub {
            e = t.ifd(t.pointer(&e, sub)?)?.0;
        }
        let e = e.iter().find(|e| e.tag == tag)?;
        Some(tiff[e.value.clone()].to_vec())
    }

    #[test]
    fn a_shot_reads_the_camera_and_when_it_was_taken() {
        let got = shot(&sample_tiff()).unwrap();
        assert_eq!(got.make.as_deref(), Some("Canon"));
        assert_eq!(got.taken.as_deref(), Some("2026:12:04 10:00:00"));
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
        const STRIP_OFFSETS: u16 = 0x0111;
        let main: Fields = vec![
            (0x010F, 2, 6, b"Nikon\0".to_vec()),
            (STRIP_OFFSETS, 4, 1, 1234u32.to_be_bytes().to_vec()),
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
        assert!(
            field(&t, None, STRIP_OFFSETS).is_none(),
            "no image-data tags"
        );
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
        let odd_sized_chunk_len = 3u32;
        let mut body = b"WEBP".to_vec();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&odd_sized_chunk_len.to_le_bytes());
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

    #[test]
    fn a_short_size_field_keeps_its_value_for_an_export_wider_than_65535() {
        let main: Fields = vec![(
            tag::IMAGE_WIDTH,
            field_type::SHORT,
            1,
            640u16.to_le_bytes().to_vec(),
        )];
        let t = write_tiff(true, main, None, None);
        let out = for_export(&t, 70000, 10, false).unwrap();
        assert_eq!(
            field(&out, None, tag::IMAGE_WIDTH).unwrap(),
            640u16.to_le_bytes()
        );
    }

    #[test]
    fn a_thumbnail_not_ending_the_block_is_zeroed_in_place_so_other_offsets_hold() {
        let mut t = sample_tiff();
        t.extend_from_slice(b"TAIL");
        let out = for_export(&t, 10, 10, false).unwrap();
        assert_eq!(out.len(), t.len());
        assert!(out.ends_with(b"TAIL"));
        assert!(!out.windows(4).any(|w| w == [0xFF, 0xD8, 0xFF, 0xD9]));
        assert_eq!(
            field(&out, Some(tag::EXIF_IFD), tag::MAKER_NOTE).unwrap(),
            b"MAKERNOT"
        );
    }

    #[test]
    fn tiff_raw_aspect_reads_previewless_dng_and_applies_orientation_and_crop() {
        for o in [1u16, 3, 6, 8] {
            let main: Fields = vec![
                (
                    tag::NEW_SUBFILE_TYPE,
                    field_type::LONG,
                    1,
                    0u32.to_le_bytes().to_vec(),
                ),
                (
                    tag::IMAGE_WIDTH,
                    field_type::LONG,
                    1,
                    4032u32.to_le_bytes().to_vec(),
                ),
                (
                    tag::IMAGE_LENGTH,
                    field_type::LONG,
                    1,
                    3024u32.to_le_bytes().to_vec(),
                ),
                (
                    tag::ORIENTATION,
                    field_type::SHORT,
                    1,
                    o.to_le_bytes().to_vec(),
                ),
            ];
            let dng = write_tiff(true, main, None, None);
            let want = if matches!(o, 6 | 8) {
                3024.0 / 4032.0
            } else {
                4032.0 / 3024.0
            };
            let got = tiff_raw_aspect(&dng).unwrap();
            assert!(
                (got - want).abs() < 0.001,
                "orientation {o}: got {got}, want {want}"
            );
        }
        let crop_values = [4000u32.to_le_bytes(), 2000u32.to_le_bytes()].concat();
        let cropped: Fields = vec![
            (
                tag::NEW_SUBFILE_TYPE,
                field_type::LONG,
                1,
                0u32.to_le_bytes().to_vec(),
            ),
            (
                tag::IMAGE_WIDTH,
                field_type::LONG,
                1,
                4032u32.to_le_bytes().to_vec(),
            ),
            (
                tag::IMAGE_LENGTH,
                field_type::LONG,
                1,
                3024u32.to_le_bytes().to_vec(),
            ),
            (
                tag::ORIENTATION,
                field_type::SHORT,
                1,
                6u16.to_le_bytes().to_vec(),
            ),
            (tag::DEFAULT_CROP_SIZE, field_type::LONG, 2, crop_values),
        ];
        let dng = write_tiff(true, cropped, None, None);
        let got = tiff_raw_aspect(&dng).unwrap();
        assert!((got - 0.5).abs() < 0.001, "cropped portrait: got {got}");
    }
}
