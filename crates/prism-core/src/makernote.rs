//! Lens-shading (vignetting) tables from manufacturer makernotes.
//!
//! DNGs carry their shading explicitly as `GainMap` opcodes (see [`crate::dng`]); several
//! native raw formats carry an equivalent radial table in their own metadata:
//!
//! * Sony ARW: the raw IFD's `VignettingCorrParams` (0x7032, a SubIFD of IFD0), a count
//!   followed by that many signed 16-bit samples (16 on most files, 11 on some) at equally
//!   spaced radii from the optical centre to the corner of the decoded frame (`r = 1` at
//!   half its diagonal), in 1/16384 gain units above unity (`gain = 1 + value / 16384`).
//!   The sibling `VignettingCorrection` tag (0x7031) must read 257 or 272. The A7 III
//!   sample (16-35mm at 32mm f/4) gives a 1.375 corner gain (0.46 EV), consistent with the
//!   lens; 1/8192 would give 0.81 EV and 1/4096 1.32 EV.
//! * Fujifilm RAF: the FujiIFD's `VignettingParams` (0xf010), nine radial positions and the
//!   relative illumination at each, as signed rationals (100 = unvignetted). Its scale
//!   rational equals the half-diagonal of the decoded frame divided by 9. The correction is
//!   100 / illumination, with a zero knot at the optical centre (the table starts at
//!   r ≈ 0.35); the neutral X-T3 table is 100 at every knot, which fixes the percentage
//!   scale.
//!
//! * Olympus/OM System ORF: the makernote's ImageProcessing IFD (makernote tag 0x2040) tag
//!   0x0801, undocumented: sixteen unsigned 16-bit gains equally spaced from the optical
//!   centre to the corner of the decoded frame, 8192 = 1.0 (the first knot is 8192 ± a few).
//!   The 16-knot shape matches Sony's. The radius is relative to the frame: the normal and
//!   high-resolution (50/80 MP) shots of one lens carry the same curve within a few units.
//!   Every sample's default crop is within ~1 % of its active area, so whether `r = 1` is
//!   the crop's corner or the active area's is not proven; the crop is used, as for Sony.
//!   All zeros means no lens data (no lens or a manual lens, fixed-lens TG/Stylus bodies).
//!
//!   Raws are not pre-corrected, by measurement (raw against the embedded JPEG, E-M1 II
//!   files included): with the documented ShadingCompensation flag (CameraSettings 0x050c,
//!   ImageProcessing 0x1012) off the JPEG is uncorrected; with it on the JPEG is brightened
//!   along this curve (OM-5: the full curve at mid radii; E-M1: part of it); and no raw,
//!   E-M1 II included, shows the missing codes a digital gain leaves at the corners. So the
//!   flag does not gate the table.
//!
//!   ImageProcessing 0x080a (64 values, inferred as four 16-knot curves) is absent on many
//!   bodies, all 8192 on most that have it and all zeros on the TG bodies. Only the E-M1 II
//!   files with the flag on hold a real curve there, about 0.35–0.4 of 0x0801's strength
//!   in EV; their JPEG/raw ratio fits neither "raw corrected by it" nor "not corrected"
//!   cleanly. Its meaning is unknown, so files with a non-trivial 0x080a are skipped (the
//!   tool falls back to a lens profile or an estimate) pending the owner's decision.
//!
//! Panasonic/Leica RW2 exposes only an on/off shading-compensation flag (ExifTool 0x008a)
//! and no correction table, so the tool falls back to a lens profile or an estimate.
//!
//! The vendor tables describe a radial gain around the optical centre of the decoded frame.
//! Here they are resampled into a rectangular [`GainGrid`] over that frame (after the
//! decoder's crop and orientation), which is what [`GainMap`] expresses.
//!
//! The TIFF/IFD work is rawler's (`GenericTiffReader`, `IFD`, `TiffReader`), except:
//! * the RAF container's big-endian pointer to its FujiIFD TIFF (rawler keeps its RAF
//!   container parsing private);
//! * the Olympus makernote, whose header, IFD and ImageProcessing sub-IFD are read here
//!   from the note's own bytes. rawler's public `orf::parse_makernote` reads the note with
//!   the outer TIFF's byte order and slices the note data unchecked (it can panic on a
//!   malformed or big-endian "OM SYSTEM" note), and its IFD reader allocates whatever count
//!   an entry claims; `OlympusNote` uses the note's own byte order and bounds every read
//!   to the note.
//!
//! Format notes are independent implementations from the public tag descriptions in
//! ExifTool's tag-name documentation (Sony raw-IFD 0x7031/0x7032, FujiFilm FujiIFD 0xf010,
//! the Olympus makernote headers and its ImageProcessing/CameraSettings sub-IFDs),
//! the public Sony spline write-up at
//! <https://discuss.pixls.us/t/sony-raw-chromatic-aberration-correction-model/21153>
//! (16 equally spaced knots; its 2^-14 fixed point is documented for the distortion and CA
//! splines and was checked against the vignetting samples), and inspection and measurement
//! of the samples above (the ORF findings come from 48 CC0 raw.pixls.us files, 2012–2025
//! bodies, compared with their embedded JPEGs). rawler's LGPL `orf.rs` was consulted for
//! the ImageProcessing sub-IFD layout (offsets relative to the makernote start); no code was
//! copied or translated from it or any other GPL/LGPL parser, correction or lens-model code,
//! and the ART issue's quoted code was not used.

use crate::io::{GainGrid, GainMap};
use crate::raw::Orient;
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{GenericTiffReader, IFD, Value};
use rawler::tags::ExifTag;
use std::io::Cursor;

/// The decoded frame inside the full sensor. Vendor tables are radial over the decoded
/// frame (the default crop/active area), so the frame's own size and orientation set the
/// radius; the sensor bounds only validate the crop.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    /// Full sensor width and height.
    pub sensor: [u32; 2],
    /// The decoded frame's top-left corner in sensor coordinates.
    pub crop_origin: [u32; 2],
    /// The decoded frame's size in sensor pixels.
    pub crop: [u32; 2],
    /// Sensor-to-frame orientation.
    pub orientation: Orient,
}

/// Side of the square gain grid the radial tables are resampled to. The tables are smooth
/// (16 or 9 samples), so this is far finer than the source data.
const GRID: u32 = 33;

/// Sony's vignetting spline stores gains above unity in 2^-14 units.
const SONY_GAIN_SCALE: f32 = 1.0 / 16384.0;

/// Olympus stores its vignetting gains with 8192 = 1.0.
const OLYMPUS_UNITY: u16 = 8192;

/// The gains a vendor table describes for `frame`, or `None` when the file is not a format
/// this module knows or its table is missing/neutral/implausible.
pub(crate) fn shading(bytes: &[u8], frame: &Frame) -> Option<GainMap> {
    let radial = if bytes.starts_with(b"FUJIFILM") {
        fuji_gains(bytes, frame)?
    } else if is_plain_tiff(bytes) {
        // Sony ARW is a plain TIFF. RW2 (IIU) uses another magic and has no table, so do
        // not make rawler parse large unknown blocks for it.
        sony_gains(bytes)?
    } else if is_orf(bytes) {
        olympus_gains(bytes)?
    } else {
        return None;
    };
    radial_map(frame, |r| radial.gain(r))
}

/// A vendor radial correction table, in frame radii (1 = the corner of the decoded frame).
enum Radial {
    /// Radii and the corresponding 100 / illumination gains, including a zero knot at the
    /// optical centre.
    Fuji { radii: Vec<f32>, gains: Vec<f32> },
    /// Equally spaced gains from the centre to the corner (Sony, Olympus).
    Equal(Vec<f32>),
}

impl Radial {
    fn gain(&self, r: f32) -> f32 {
        match self {
            Radial::Fuji { radii, gains } => interp(radii, gains, r),
            Radial::Equal(gains) => {
                let n = gains.len() as f32;
                let t = (r.clamp(0.0, 1.0) * (n - 1.0)).min(n - 1.0);
                let i = (t.floor() as usize).min(gains.len().saturating_sub(2));
                gains[i] + (gains[i + 1] - gains[i]) * (t - i as f32)
            }
        }
    }
}

/// Turn a radial gain function into a rectangular grid over the decoded frame.
fn radial_map(frame: &Frame, gain: impl Fn(f32) -> f32) -> Option<GainMap> {
    let [cw, ch] = frame.crop;
    if cw < 2 || ch < 2 {
        return None;
    }
    let (x0, y0) = (frame.crop_origin[0] as u64, frame.crop_origin[1] as u64);
    if x0 + cw as u64 > frame.sensor[0] as u64 || y0 + ch as u64 > frame.sensor[1] as u64 {
        return None;
    }
    let half_diag = 0.5 * ((cw as f64).powi(2) + (ch as f64).powi(2)).sqrt() as f32;
    let (swap, flip_x, flip_y) = frame.orientation.fractional();
    let n = GRID as usize;
    let mut gains = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let (u, v) = (i as f32 / (n - 1) as f32, j as f32 / (n - 1) as f32);
            let (a, b) = if swap { (v, u) } else { (u, v) };
            let (p, q) = (
                if flip_x { 1.0 - a } else { a },
                if flip_y { 1.0 - b } else { b },
            );
            // The table is relative to the decoded frame, so use its fractions directly.
            let sx = p * cw as f32;
            let sy = q * ch as f32;
            let r = ((sx - cw as f32 * 0.5).powi(2) + (sy - ch as f32 * 0.5).powi(2)).sqrt()
                / half_diag;
            let g = gain(r);
            if !g.is_finite() || g <= 0.0 {
                return None;
            }
            gains.push(g);
        }
    }
    Some(GainMap {
        period: [1, 1],
        grids: vec![GainGrid {
            points: [GRID, GRID],
            origin: [0.0, 0.0],
            spacing: [1.0 / (GRID - 1) as f32; 2],
            gains,
        }],
    })
}

// ---------------------------------------------------------------------------------------
// Fujifilm RAF

/// `VignettingParams` (0xf010): one scale rational, then nine radii and nine relative
/// illumination values. The illumination is a percentage of the centre (100 = unvignetted);
/// the rationals use a denominator of 2048 but the value is the percentage.
fn fuji_gains(bytes: &[u8], frame: &Frame) -> Option<Radial> {
    let ifd = fuji_ifd(bytes)?;
    let params = ifd.get_entry(0xf010u16)?;
    let Value::SRational(values) = &params.value else {
        return None;
    };
    if values.len() != 19 {
        return None;
    }
    let values: Vec<f64> = values
        .iter()
        .map(|r| {
            if r.d != 0 {
                r.n as f64 / r.d as f64
            } else {
                f64::NAN
            }
        })
        .collect();
    let (scale, rest) = values.split_first()?;
    let (radii, illumination) = rest.split_at(9);
    if radii.windows(2).any(|w| w[1] <= w[0]) || radii[0] <= 0.0 {
        return None;
    }
    if illumination.iter().any(|f| !f.is_finite() || *f <= 0.0) {
        return None;
    }
    // The first rational is the half-diagonal of the decoded frame (the default crop/active
    // area) divided by the number of radial samples; it must agree with this frame, so a
    // table from another sensor/crop never puts its falloff in the wrong place.
    let [cw, ch] = frame.crop;
    let half_diag = 0.5 * ((cw as f64).powi(2) + (ch as f64).powi(2)).sqrt();
    if (scale * 9.0 - half_diag).abs() > half_diag * 0.005 {
        return None;
    }
    // The table is a percentage of the centre illumination (100 = unvignetted); the
    // correction is 100 / V. The first knot is at r ≈ 0.35, so add a zero knot with no
    // correction at the optical centre.
    let gains: Vec<f32> = illumination.iter().map(|f| (100.0 / f) as f32).collect();
    if gains
        .iter()
        .any(|g| !g.is_finite() || !(0.25..=4.0).contains(g))
    {
        return None;
    }
    if gains.iter().copied().fold(1.0f32, f32::max) < 1.001 {
        return None; // a neutral table: nothing to correct
    }
    let mut radii_out: Vec<f32> = Vec::with_capacity(radii.len() + 1);
    radii_out.push(0.0);
    radii_out.extend(radii.iter().map(|r| *r as f32));
    let mut all_gains = Vec::with_capacity(gains.len() + 1);
    all_gains.push(1.0);
    all_gains.extend(gains);
    Some(Radial::Fuji {
        radii: radii_out,
        gains: all_gains,
    })
}

// ---------------------------------------------------------------------------------------
// Sony ARW

/// `VignettingCorrParams` (0x7032): a count followed by that many signed samples at equally
/// spaced radii from the optical centre to the corner of the decoded frame. The tag's u16
/// count is capped at 33 (32 samples) to bound the map.
///
/// The sibling `VignettingCorrection` tag (0x7031) is the lens-correction code written by
/// the body: 257 and 272 are the values on real files with a table, while 256, 511 and a
/// missing tag mean there is nothing to use. This is a setting/format code, not evidence
/// that the raw pixels were already corrected; no Sony sample pair has shown that.
fn sony_gains(bytes: &[u8]) -> Option<Radial> {
    let tiff = GenericTiffReader::new(&mut Cursor::new(bytes), 0, 0, None, &[]).ok()?;
    let make = tiff.get_entry(ExifTag::Make)?.value.as_string()?;
    if !make.trim_matches(['\0', ' ']).eq_ignore_ascii_case("SONY") {
        return None;
    }
    let ifd = tiff.find_first_ifd_with_tag(ExifTag::VignettingCorrParams)?;
    let setting = ifd
        .get_entry(ExifTag::VignettingCorrection)
        .or_else(|| tiff.get_entry(ExifTag::VignettingCorrection))?;
    let code = match setting.value_type() {
        3 => setting.value.force_u16(0) as u32,
        4 => setting.value.force_u32(0),
        _ => return None,
    };
    if !matches!(code, 257 | 272) {
        return None;
    }
    let params = ifd.get_entry(ExifTag::VignettingCorrParams)?;
    if params.value_type() != 8 || !(3..=33).contains(&params.count()) {
        return None;
    }
    let values: Vec<i16> = (0..params.count() as usize)
        .map(|i| params.value.force_i16(i))
        .collect();
    let (&count, samples) = values.split_first()?;
    if samples.len() < 2 || count as usize != samples.len() {
        return None;
    }
    let gains: Vec<f32> = samples
        .iter()
        .map(|v| 1.0 + *v as f32 * SONY_GAIN_SCALE)
        .collect();
    if gains
        .iter()
        .any(|g| !g.is_finite() || !(0.25..=4.0).contains(g))
    {
        return None;
    }
    if gains.iter().copied().fold(1.0f32, f32::max) < 1.001 {
        return None; // a neutral table: nothing to correct
    }
    Some(Radial::Equal(gains))
}

// ---------------------------------------------------------------------------------------
// Olympus / OM System ORF

/// ImageProcessing 0x0801: equally spaced gains from the optical centre to the corner of the
/// decoded frame, 8192 = 1.0. `None` for a missing, all-zero (no lens data), neutral or
/// implausible table, and when ImageProcessing 0x080a holds a real curve (see the module
/// docs).
fn olympus_gains(bytes: &[u8]) -> Option<Radial> {
    let (note, ip) = OlympusNote::image_processing(bytes)?;
    if note.entry(ip, 0x080a).is_some() {
        let other = note.shorts(ip, 0x080a)?;
        let trivial = |v: u16| other.iter().all(|x| *x == v);
        if !trivial(OLYMPUS_UNITY) && !trivial(0) {
            return None;
        }
    }
    let curve = note.shorts(ip, 0x0801)?;
    if !(3..=33).contains(&curve.len()) {
        return None;
    }
    let gains: Vec<f32> = curve
        .iter()
        .map(|v| *v as f32 / OLYMPUS_UNITY as f32)
        .collect();
    // Zero knots mean "no lens data". Gains run up to the u16 limit (8.0); real tables reach
    // 3.76 at the corner (M.14-42mm EZ wide open), so Sony's and Fuji's 4.0 cap is too low.
    if (gains[0] - 1.0).abs() > 0.01 || gains.iter().any(|g| !(0.25..=8.0).contains(g)) {
        return None;
    }
    // A table whose largest gain is under 1 % is neutral: the E-PL5 writes a +1-per-knot
    // ramp (corner 1.002) for a third-party lens, which is not a correction.
    if gains.iter().copied().fold(1.0f32, f32::max) < 1.01 {
        return None;
    }
    Some(Radial::Equal(gains))
}

/// An Olympus makernote's bytes and byte order. Its IFDs and their values are read from
/// these bytes only: every offset is relative to the note's start and checked against its
/// length.
struct OlympusNote<'a> {
    data: &'a [u8],
    big_endian: bool,
}

/// One IFD entry: its type, count and the position of its four-byte value field.
struct NoteEntry {
    typ: u16,
    count: u32,
    field: usize,
}

impl<'a> OlympusNote<'a> {
    /// The makernote of the ORF `bytes` and the offset of its ImageProcessing sub-IFD (tag
    /// 0x2040). The note starts with "OLYMPUS\0" + byte order + version (IFD at +12) or
    /// "OM SYSTEM\0\0\0" + byte order + version (IFD at +16). Older "OLYMP\0" notes
    /// predate the table and are not read.
    fn image_processing(bytes: &'a [u8]) -> Option<(Self, usize)> {
        let tiff = GenericTiffReader::new(&mut Cursor::new(bytes), 0, 0, None, &[]).ok()?;
        let exif = tiff.find_first_ifd_with_tag(ExifTag::MakerNotes)?;
        let entry = exif.get_entry(ExifTag::MakerNotes)?;
        let start = (exif.base as usize).checked_add(entry.offset()?)?;
        let len = match &entry.value {
            Value::Undefined(note) => note.len(),
            _ => return None,
        };
        let data = bytes.get(start..start.checked_add(len)?)?;
        let (ifd, order_at) = if data.starts_with(b"OLYMPUS\0") {
            (12, 8)
        } else if data.starts_with(b"OM SYSTEM\0\0\0") {
            (16, 12)
        } else {
            return None;
        };
        let big_endian = match data.get(order_at..order_at + 2)? {
            b"II" => false,
            b"MM" => true,
            _ => return None,
        };
        let note = OlympusNote { data, big_endian };
        // 0x2040 is an IFD (13) or LONG (4) pointer, or the sub-IFD stored as an UNDEFINED
        // blob (7); either way the value field holds the sub-IFD's offset.
        let e = note.entry(ifd, 0x2040)?;
        let pointer = matches!((e.typ, e.count), (13 | 4, 1)) || (e.typ == 7 && e.count > 4);
        if !pointer {
            return None;
        }
        let ip = note.u32(e.field)? as usize;
        note.entry_count(ip)?;
        Some((note, ip))
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b: [u8; 2] = self.data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    /// The entry count of the IFD at `ifd`, when the whole IFD record (count, 12-byte
    /// entries and next-IFD pointer) lies inside the note.
    fn entry_count(&self, ifd: usize) -> Option<usize> {
        let n = self.u16(ifd)? as usize;
        let end = ifd.checked_add(2 + n * 12 + 4)?;
        (end <= self.data.len()).then_some(n)
    }

    /// The entry for `tag` in the IFD at `ifd`.
    fn entry(&self, ifd: usize, tag: u16) -> Option<NoteEntry> {
        (0..self.entry_count(ifd)?).find_map(|i| {
            let at = ifd + 2 + i * 12;
            (self.u16(at)? == tag).then_some(())?;
            Some(NoteEntry {
                typ: self.u16(at + 2)?,
                count: self.u32(at + 4)?,
                field: at + 8,
            })
        })
    }

    /// The values of a SHORT entry (at most 256 of them), in line or at the offset its
    /// value field holds; `None` when the entry is missing, not SHORT or overruns the note.
    fn shorts(&self, ifd: usize, tag: u16) -> Option<Vec<u16>> {
        let e = self.entry(ifd, tag)?;
        if e.typ != 3 || e.count > 256 {
            return None;
        }
        let n = e.count as usize;
        let at = if n * 2 <= 4 {
            e.field
        } else {
            self.u32(e.field)? as usize
        };
        (0..n).map(|i| self.u16(at.checked_add(i * 2)?)).collect()
    }
}

/// Linear interpolation in `r²` through a radial table, clamped at both ends. Vignetting
/// tables are smooth in the square of the radius (the illumination falls as cos⁴).
fn interp(radii: &[f32], values: &[f32], r: f32) -> f32 {
    if r <= radii[0] {
        return values[0];
    }
    let r2 = r * r;
    for i in 1..radii.len() {
        if r <= radii[i] {
            let (r0, r1) = (radii[i - 1] * radii[i - 1], radii[i] * radii[i]);
            let f = ((r2 - r0) / (r1 - r0)).clamp(0.0, 1.0);
            return values[i - 1] + (values[i] - values[i - 1]) * f;
        }
    }
    *values.last().unwrap()
}

/// The RAF's FujiIFD (the IFD behind tag 0xf000 of the FujiIFD TIFF), or `None` when
/// `bytes` is not a RAF or the IFD cannot be read.
pub(crate) fn fuji_ifd(bytes: &[u8]) -> Option<IFD> {
    if !bytes.starts_with(b"FUJIFILM") {
        return None;
    }
    // rawler's RAF decoder keeps its container parsing private, so read the documented
    // big-endian pointer at offset 100 to the FujiIFD's TIFF and hand that TIFF to rawler.
    let base = be_u32(bytes, 100)?;
    let tiff = GenericTiffReader::new_with_buffer(bytes, base, 0, None).ok()?;
    let root = tiff.root_ifd();
    let mut cursor = Cursor::new(bytes);
    // 0xf000 is an IFD-typed tag; rawler reads its value as a byte, so take the raw four
    // bytes with the IFD's endianness.
    let offset = root
        .get_entry_raw_with_len(0xf000u16, &mut cursor, 4)
        .ok()??
        .get_force_u32(0);
    IFD::new(&mut cursor, offset, base, 0, root.endian, &[]).ok()
}

/// Whether `buf` starts with a plain little- or big-endian TIFF header (magic 42).
pub(crate) fn is_plain_tiff(buf: &[u8]) -> bool {
    matches!(
        buf.get(0..4),
        Some([b'I', b'I', 42, 0]) | Some([b'M', b'M', 0, 42])
    )
}

/// Whether `buf` starts with an ORF header: TIFF with Olympus's own magic ("IIRO", "IIRS",
/// "MMOR").
fn is_orf(buf: &[u8]) -> bool {
    matches!(buf.get(0..4), Some(b"IIRO") | Some(b"IIRS") | Some(b"MMOR"))
}

/// The RAF container's pointer at offset 100 is big-endian regardless of the TIFF endianness.
fn be_u32(buf: &[u8], at: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sony_frame() -> Frame {
        // ILCE-7M3: 6048×4024 sensor, 6000×4000 default crop at (12, 12).
        Frame {
            sensor: [6048, 4024],
            crop_origin: [12, 12],
            crop: [6000, 4000],
            orientation: Orient::Normal,
        }
    }

    fn fuji_frame() -> Frame {
        // X-T4: 6384×4182 sensor, 6240×4160 default crop at (6, 13).
        Frame {
            sensor: [6384, 4182],
            crop_origin: [6, 13],
            crop: [6240, 4160],
            orientation: Orient::Normal,
        }
    }

    struct RawEntry {
        tag: u16,
        typ: u16,
        count: u32,
        bytes: Vec<u8>,
    }

    fn endian_u16(v: u16, le: bool) -> [u8; 2] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    fn endian_u32(v: u32, le: bool) -> [u8; 4] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    /// A bare IFD at `start`; out-of-line value offsets are relative to the TIFF header.
    fn ifd_at(entries: &[RawEntry], start: usize, le: bool) -> Vec<u8> {
        let mut out = endian_u16(entries.len() as u16, le).to_vec();
        let data_at = start + 2 + entries.len() * 12 + 4;
        let mut data = Vec::new();
        for e in entries {
            out.extend(endian_u16(e.tag, le));
            out.extend(endian_u16(e.typ, le));
            out.extend(endian_u32(e.count, le));
            if e.bytes.len() <= 4 {
                let mut v = e.bytes.clone();
                v.resize(4, 0);
                out.extend(v);
            } else {
                out.extend(endian_u32((data_at + data.len()) as u32, le));
                data.extend(&e.bytes);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            }
        }
        out.extend(endian_u32(0, le));
        out.extend(data);
        out
    }

    fn i16s(values: &[i16], le: bool) -> Vec<u8> {
        values
            .iter()
            .flat_map(|v| endian_u16(*v as u16, le))
            .collect()
    }

    const SONY_VALUES: [i16; 17] = [
        16, 0, 32, 144, 320, 560, 864, 1216, 1632, 2096, 2608, 3152, 3728, 4320, 4928, 5536, 6144,
    ];

    /// A Sony ARW-like TIFF: IFD0 (Make + SubIFD pointer) and the raw SubIFD with 0x7031
    /// and 0x7032. `setting` is the 0x7031 code; `None` omits the tag.
    fn sony_file(values: &[i16], setting: Option<u16>, le: bool) -> Vec<u8> {
        let root_len = 2 + 2 * 12 + 4;
        let sub_off = 8 + root_len;
        let mut f = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        f.extend(endian_u32(8, le));
        f.extend(ifd_at(
            &[
                RawEntry {
                    tag: 0x010f,
                    typ: 2,
                    count: 4,
                    bytes: b"SONY".to_vec(),
                },
                RawEntry {
                    tag: 0x014a,
                    typ: 4,
                    count: 1,
                    bytes: endian_u32(sub_off as u32, le).to_vec(),
                },
            ],
            8,
            le,
        ));
        assert_eq!(f.len(), sub_off);
        let mut sub = Vec::new();
        if let Some(setting) = setting {
            sub.push(RawEntry {
                tag: 0x7031,
                typ: 3,
                count: 1,
                bytes: endian_u16(setting, le).to_vec(),
            });
        }
        sub.push(RawEntry {
            tag: 0x7032,
            typ: 8,
            count: values.len() as u32,
            bytes: i16s(values, le),
        });
        f.extend(ifd_at(&sub, sub_off, le));
        f
    }

    #[test]
    fn sony_params_become_a_radial_gain_map() {
        let gm =
            shading(&sony_file(&SONY_VALUES, Some(257), true), &sony_frame()).expect("sony map");
        assert_eq!(gm.period, [1, 1]);
        let grid = &gm.grids[0];
        assert_eq!(grid.points, [GRID, GRID]);
        let centre = grid.gain_at(0.5, 0.5);
        assert!((centre - 1.0).abs() < 0.01, "{centre}");
        let corner = grid.gain_at(0.0, 0.0);
        let want = 1.0 + 6144.0 / 16384.0;
        assert!((corner - want).abs() < 0.01, "{corner} vs {want}");
        assert!(grid.gain_at(0.1, 0.5) < grid.gain_at(0.0, 0.5));
    }

    #[test]
    fn sony_setting_codes_gate_the_table() {
        for code in [257, 272] {
            assert!(
                shading(&sony_file(&SONY_VALUES, Some(code), true), &sony_frame()).is_some(),
                "{code}"
            );
        }
        for code in [256, 511] {
            assert!(
                shading(&sony_file(&SONY_VALUES, Some(code), true), &sony_frame()).is_none(),
                "{code}"
            );
        }
        assert!(shading(&sony_file(&SONY_VALUES, None, true), &sony_frame()).is_none());
    }

    #[test]
    fn short_sony_tables_are_rejected() {
        // Count 2 means one sample; a second one does not exist.
        assert!(shading(&sony_file(&[2, 0], Some(257), true), &sony_frame()).is_none());
    }

    #[test]
    fn sony_tables_of_other_lengths_are_supported() {
        let values = [
            11i16, 0, 64, 352, 784, 1296, 1792, 2288, 2768, 3280, 3824, 4416,
        ];
        let gm = shading(&sony_file(&values, Some(257), true), &sony_frame()).expect("sony map");
        let grid = &gm.grids[0];
        assert!((grid.gain_at(0.5, 0.5) - 1.0).abs() < 0.01);
        let want = 1.0 + 4416.0 / 16384.0;
        assert!((grid.gain_at(0.0, 0.0) - want).abs() < 0.01);
    }

    #[test]
    fn sony_big_endian_files_are_read() {
        let gm =
            shading(&sony_file(&SONY_VALUES, Some(257), false), &sony_frame()).expect("sony map");
        let corner = gm.grids[0].gain_at(0.0, 0.0);
        assert!((corner - (1.0 + 6144.0 / 16384.0)).abs() < 0.01, "{corner}");
    }

    #[test]
    fn sony_neutral_tables_and_non_sony_files_are_ignored() {
        let mut neutral = SONY_VALUES;
        neutral[1..].fill(0);
        assert!(shading(&sony_file(&neutral, Some(257), true), &sony_frame()).is_none());
        // A non-SONY file with the same table is not used.
        let mut other = sony_file(&SONY_VALUES, Some(257), true);
        other[18] = b'X'; // Make value, "SONY" -> "XONY"
        assert!(shading(&other, &sony_frame()).is_none());
    }

    fn sr(n: i32, d: i32, le: bool) -> Vec<u8> {
        [endian_u32(n as u32, le), endian_u32(d as u32, le)].concat()
    }

    /// A minimal RAF: header, big-endian pointer at 100 to the FujiIFD TIFF, and 0xf010.
    fn raf(radii: &[f64], illumination: &[f64], half_diag: f64, le: bool) -> Vec<u8> {
        let mut file = vec![0u8; 0xa0];
        file[0..8].copy_from_slice(b"FUJIFILM");
        let base = 0x200u32;
        file[100..104].copy_from_slice(&base.to_be_bytes());
        file.resize(base as usize, 0);
        let fuji_ifd_off = 8 + 2 + 12 + 4;
        let mut params = sr(half_diag as i32, 9, le);
        for r in radii {
            params.extend(sr((r * 1420.0) as i32, 1420, le));
        }
        for v in illumination {
            params.extend(sr((v * 2048.0) as i32, 2048, le));
        }
        let fuji_ifd = ifd_at(
            &[RawEntry {
                tag: 0xf010,
                typ: 10,
                count: 19,
                bytes: params,
            }],
            fuji_ifd_off,
            le,
        );
        let mut tiff = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        tiff.extend(endian_u32(8, le));
        tiff.extend(endian_u16(1, le)); // one 0xf000 entry
        tiff.extend(endian_u16(0xf000, le));
        tiff.extend(endian_u16(13, le));
        tiff.extend(endian_u32(1, le));
        tiff.extend(endian_u32(fuji_ifd_off as u32, le));
        tiff.extend(endian_u32(0, le));
        tiff.extend(fuji_ifd);
        file.extend(tiff);
        file
    }

    fn fuji_radii() -> Vec<f64> {
        (1..=9).map(|i| (i as f64 / 8.0).sqrt()).collect()
    }

    const FUJI_FALLOFF: [f64; 9] = [
        98.46, 96.88, 94.90, 90.98, 84.73, 78.44, 72.96, 67.46, 67.46,
    ];

    #[test]
    fn fuji_params_become_a_normalised_radial_map() {
        let file = raf(&fuji_radii(), &FUJI_FALLOFF, 3749.0, true);
        let gm = shading(&file, &fuji_frame()).expect("fuji map");
        let grid = &gm.grids[0];
        let centre = grid.gain_at(0.5, 0.5);
        assert!((centre - 1.0).abs() < 0.01, "{centre}");
        let corner = grid.gain_at(0.0, 0.0);
        let want = 100.0 / 67.46;
        assert!((corner - want).abs() < 0.03, "{corner} vs {want}");
        assert!(grid.gain_at(0.0, 0.5) > 1.0);
    }

    #[test]
    fn fuji_big_endian_files_are_read() {
        let file = raf(&fuji_radii(), &FUJI_FALLOFF, 3749.0, false);
        let gm = shading(&file, &fuji_frame()).expect("fuji map");
        let corner = gm.grids[0].gain_at(0.0, 0.0);
        assert!((corner - 100.0 / 67.46).abs() < 0.03, "{corner}");
    }

    #[test]
    fn fuji_neutral_tables_and_wrong_sensors_are_ignored() {
        let neutral = [100.0; 9];
        assert!(shading(&raf(&fuji_radii(), &neutral, 3749.0, true), &fuji_frame()).is_none());
        let falloff = [100.0, 95.0, 90.0, 85.0, 80.0, 75.0, 70.0, 65.0, 60.0];
        assert!(shading(&raf(&fuji_radii(), &falloff, 3000.0, true), &fuji_frame()).is_none());
        // The full raw's half-diagonal (3816) is not the decoded crop's (3749).
        assert!(shading(&raf(&fuji_radii(), &falloff, 3816.0, true), &fuji_frame()).is_none());
    }

    #[test]
    fn fuji_implausible_tables_are_ignored() {
        let mut unordered = fuji_radii();
        unordered.swap(2, 3);
        assert!(shading(&raf(&unordered, &FUJI_FALLOFF, 3749.0, true), &fuji_frame()).is_none());
        // Illumination near zero would ask for a gain far outside a lens's range.
        let mut dark = FUJI_FALLOFF;
        dark[8] = 1.0;
        assert!(shading(&raf(&fuji_radii(), &dark, 3749.0, true), &fuji_frame()).is_none());
    }

    fn olympus_frame() -> Frame {
        // E-M10 III: 4640×3472 sensor, 4608×3456 default crop at (8, 8).
        Frame {
            sensor: [4640, 3472],
            crop_origin: [8, 8],
            crop: [4608, 3456],
            orientation: Orient::Normal,
        }
    }

    /// E-M10 III with the M.17mm f/1.8 (ImageProcessing 0x0801).
    const OLYMPUS_CURVE: [u16; 16] = [
        8208, 8249, 8337, 8458, 8614, 8808, 9033, 9297, 9601, 9929, 10293, 10736, 11204, 11776,
        12714, 14730,
    ];

    fn u16s(values: &[u16], le: bool) -> Vec<u8> {
        values.iter().flat_map(|v| endian_u16(*v, le)).collect()
    }

    /// The Olympus makernote: header, its IFD with a 0x2040 pointer, and the ImageProcessing
    /// IFD with 0x0801 and optionally 0x080a. Offsets are relative to the makernote start.
    fn olympus_note(curve: &[u16], other: Option<&[u16]>, om: bool, le: bool) -> Vec<u8> {
        olympus_note_with(curve, other, om, le, 13)
    }

    /// [`olympus_note`] with the 0x2040 pointer written as type `pointer_type`.
    fn olympus_note_with(
        curve: &[u16],
        other: Option<&[u16]>,
        om: bool,
        le: bool,
        pointer_type: u16,
    ) -> Vec<u8> {
        let mut note = if om {
            b"OM SYSTEM\0\0\0".to_vec()
        } else {
            b"OLYMPUS\0".to_vec()
        };
        note.extend(if le { b"II" } else { b"MM" });
        note.extend(endian_u16(3, le));
        let note_ifd = note.len();
        let ip_at = note_ifd + 2 + 12 + 4;
        note.extend(ifd_at(
            &[RawEntry {
                tag: 0x2040,
                typ: pointer_type,
                count: 1,
                bytes: endian_u32(ip_at as u32, le).to_vec(),
            }],
            note_ifd,
            le,
        ));
        let mut ip = vec![RawEntry {
            tag: 0x0801,
            typ: 3,
            count: curve.len() as u32,
            bytes: u16s(curve, le),
        }];
        if let Some(other) = other {
            ip.push(RawEntry {
                tag: 0x080a,
                typ: 3,
                count: other.len() as u32,
                bytes: u16s(other, le),
            });
        }
        note.extend(ifd_at(&ip, ip_at, le));
        note
    }

    /// A minimal ORF: Olympus magic, IFD0 with an Exif pointer, Exif IFD with the makernote.
    fn orf_with_note(note: Vec<u8>, le: bool) -> Vec<u8> {
        let mut f = if le {
            b"IIRO".to_vec()
        } else {
            b"MMOR".to_vec()
        };
        f.extend(endian_u32(8, le));
        let exif_at = 8 + 2 + 12 + 4;
        f.extend(ifd_at(
            &[RawEntry {
                tag: 0x8769,
                typ: 4,
                count: 1,
                bytes: endian_u32(exif_at as u32, le).to_vec(),
            }],
            8,
            le,
        ));
        assert_eq!(f.len(), exif_at);
        f.extend(ifd_at(
            &[RawEntry {
                tag: 0x927c,
                typ: 7,
                count: note.len() as u32,
                bytes: note,
            }],
            exif_at,
            le,
        ));
        f
    }

    fn orf(curve: &[u16], other: Option<&[u16]>, om: bool, le: bool) -> Vec<u8> {
        orf_with_note(olympus_note(curve, other, om, le), le)
    }

    #[test]
    fn olympus_curve_becomes_a_radial_gain_map() {
        let gm = shading(&orf(&OLYMPUS_CURVE, None, false, true), &olympus_frame())
            .expect("olympus map");
        let grid = &gm.grids[0];
        let centre = grid.gain_at(0.5, 0.5);
        assert!((centre - 8208.0 / 8192.0).abs() < 0.01, "{centre}");
        let corner = grid.gain_at(0.0, 0.0);
        let want = 14730.0 / 8192.0;
        assert!((corner - want).abs() < 0.01, "{corner} vs {want}");
        // Knots are equally spaced to the corner: half way is between knots 7 and 8.
        let mid = grid.gain_at(0.25, 0.25);
        let want = (9297.0 + 9601.0) / 2.0 / 8192.0;
        assert!((mid - want).abs() < 0.01, "{mid} vs {want}");
    }

    #[test]
    fn om_system_and_big_endian_makernotes_are_read() {
        for (om, le) in [(true, true), (true, false), (false, false)] {
            let gm = shading(&orf(&OLYMPUS_CURVE, None, om, le), &olympus_frame())
                .unwrap_or_else(|| panic!("om {om} le {le}"));
            let corner = gm.grids[0].gain_at(1.0, 1.0);
            assert!((corner - 14730.0 / 8192.0).abs() < 0.01, "{corner}");
        }
    }

    #[test]
    fn olympus_pointer_types_are_checked() {
        let read = |typ| {
            let note = olympus_note_with(&OLYMPUS_CURVE, None, false, true, typ);
            shading(&orf_with_note(note, true), &olympus_frame())
        };
        assert!(read(13).is_some());
        assert!(read(4).is_some(), "a LONG pointer");
        assert!(read(3).is_none(), "a SHORT is not a pointer");
        assert!(read(7).is_none(), "a 1-byte UNDEFINED is not a sub-IFD");
    }

    #[test]
    fn olympus_tables_without_lens_data_are_ignored() {
        // No lens or a fixed-lens body: all zeros.
        assert!(shading(&orf(&[0; 16], None, false, true), &olympus_frame()).is_none());
        // E-5 (Four Thirds) writes unity knots.
        assert!(shading(&orf(&[8192; 16], None, false, true), &olympus_frame()).is_none());
        // E-PL5 with a third-party lens writes a +1-per-knot ramp.
        let ramp: Vec<u16> = (8193..=8208).collect();
        assert!(shading(&orf(&ramp, None, false, true), &olympus_frame()).is_none());
        // A first knot far from unity is not a gain curve.
        let mut shifted = OLYMPUS_CURVE;
        shifted[0] = 9000;
        assert!(shading(&orf(&shifted, None, false, true), &olympus_frame()).is_none());
    }

    #[test]
    fn olympus_second_curve_gates_the_table() {
        let neutral = [8192u16; 64];
        // All 8192 (most bodies) or all zeros (TG bodies) is not a curve.
        for trivial in [neutral, [0; 64]] {
            assert!(
                shading(
                    &orf(&OLYMPUS_CURVE, Some(&trivial), false, true),
                    &olympus_frame()
                )
                .is_some()
            );
        }
        // E-M1 II with ShadingCompensation on: 0x080a holds a weaker curve whose role is
        // unknown, so the file is skipped.
        let mut other = neutral;
        other[15] = 10604;
        assert!(
            shading(
                &orf(&OLYMPUS_CURVE, Some(&other), false, true),
                &olympus_frame()
            )
            .is_none()
        );
    }

    #[test]
    fn malformed_olympus_makernotes_are_ignored() {
        // Unknown makernote header.
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[0] = b'X';
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        // Bad byte-order mark.
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[8] = b'X';
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        // ImageProcessing pointer outside the file.
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        let ptr = 12 + 2 + 8; // value field of the 0x2040 entry
        note[ptr..ptr + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        // The 0x0801 values point past the end of the makernote.
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        let ip = 12 + 2 + 12 + 4;
        let values = ip + 2 + 8; // value field of the 0x0801 entry
        let len = note.len() as u32;
        note[values..values + 4].copy_from_slice(&(len - 30).to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        // An ImageProcessing IFD whose entry count runs past the makernote.
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[ip..ip + 2].copy_from_slice(&1000u16.to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        // Every truncation of a valid file is rejected without panicking.
        let file = orf(&OLYMPUS_CURVE, None, false, true);
        for len in 0..file.len() {
            assert!(shading(&file[..len], &olympus_frame()).is_none(), "{len}");
        }
    }

    #[test]
    fn radial_map_follows_the_frame_orientation() {
        let f = Frame {
            orientation: Orient::Rotate90,
            ..sony_frame()
        };
        let gm = radial_map(&f, |r| 1.0 + r).expect("map");
        let grid = &gm.grids[0];
        let expected = |u: f32, v: f32| {
            // Rotate90 maps (u, v) to source-crop (v, 1 - u).
            let (sx, sy) = (v * 6000.0, (1.0 - u) * 4000.0);
            let r = ((sx - 3000.0).powi(2) + (sy - 2000.0).powi(2)).sqrt()
                / (0.5 * (6000.0f32.powi(2) + 4000.0f32.powi(2)).sqrt());
            1.0 + r
        };
        assert!((grid.gain_at(0.5, 0.5) - 1.0).abs() < 0.01);
        for (u, v) in [(1.0, 0.5), (0.5, 0.0), (0.0, 1.0)] {
            let got = grid.gain_at(u, v);
            let want = expected(u, v);
            assert!((got - want).abs() < 0.02, "({u},{v}): {got} vs {want}");
        }
    }

    #[test]
    fn non_raw_bytes_are_ignored() {
        assert!(shading(b"not a raw file", &sony_frame()).is_none());
    }
}
