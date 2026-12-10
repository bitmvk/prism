use crate::io::{GainGrid, GainMap};
use crate::raw::Orient;
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{GenericTiffReader, IFD, Value};
use rawler::tags::ExifTag;
use std::io::Cursor;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub sensor: [u32; 2],
    pub crop_origin: [u32; 2],
    pub crop: [u32; 2],
    pub orientation: Orient,
}

const GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES: u32 = 33;

const SONY_GAIN_SCALE: f32 = 1.0 / 16384.0;

const OLYMPUS_UNITY: u16 = 8192;
const OLYMPUS_IP_VIGNETTING_GAINS: u16 = 0x0801;
const OLYMPUS_IP_UNKNOWN_CURVES: u16 = 0x080a;
const FUJI_VIGNETTING_PARAMS: u16 = 0xf010;
const FUJI_KNOTS: usize = 9;
const FUJI_VIGNETTING_LEN_SCALE_RADII_ILLUMINATION: usize = 1 + 2 * FUJI_KNOTS;

pub(crate) fn shading(bytes: &[u8], frame: &Frame) -> Option<GainMap> {
    let radial = if bytes.starts_with(b"FUJIFILM") {
        fuji_gains(bytes, frame)?
    } else if is_plain_tiff(bytes) {
        sony_gains(bytes)?
    } else if is_orf(bytes) {
        olympus_gains(bytes)?
    } else {
        return None;
    };
    radial_map(frame, |r| radial.gain(r))
}

enum Radial {
    Fuji { radii: Vec<f32>, gains: Vec<f32> },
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
    let n = GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES as usize;
    let mut gains = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let (u, v) = (i as f32 / (n - 1) as f32, j as f32 / (n - 1) as f32);
            let (a, b) = if swap { (v, u) } else { (u, v) };
            let (p, q) = (
                if flip_x { 1.0 - a } else { a },
                if flip_y { 1.0 - b } else { b },
            );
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
            points: [GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES, GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES],
            origin: [0.0, 0.0],
            spacing: [1.0 / (GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES - 1) as f32; 2],
            gains,
        }],
    })
}

fn fuji_gains(bytes: &[u8], frame: &Frame) -> Option<Radial> {
    let ifd = fuji_ifd(bytes)?;
    let params = ifd.get_entry(FUJI_VIGNETTING_PARAMS)?;
    let Value::SRational(values) = &params.value else {
        return None;
    };
    if values.len() != FUJI_VIGNETTING_LEN_SCALE_RADII_ILLUMINATION {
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
    let (radii, illumination_percent_of_centre) = rest.split_at(FUJI_KNOTS);
    let illumination = illumination_percent_of_centre;
    if radii.windows(2).any(|w| w[1] <= w[0]) || radii[0] <= 0.0 {
        return None;
    }
    if illumination.iter().any(|f| !f.is_finite() || *f <= 0.0) {
        return None;
    }
    let [cw, ch] = frame.crop;
    let half_diag = 0.5 * ((cw as f64).powi(2) + (ch as f64).powi(2)).sqrt();
    let scale_is_half_diagonal_over_9_so_another_frames_table_never_matches =
        (scale * FUJI_KNOTS as f64 - half_diag).abs() <= half_diag * 0.005;
    if !scale_is_half_diagonal_over_9_so_another_frames_table_never_matches {
        return None;
    }
    let gains: Vec<f32> = illumination.iter().map(|percent| (100.0 / percent) as f32).collect();
    if gains
        .iter()
        .any(|g| !g.is_finite() || !(0.25..=4.0).contains(g))
    {
        return None;
    }
    if is_neutral(&gains, 1.001) {
        return None;
    }
    let first_knot_near_r_0_35_so_add_an_uncorrected_centre_knot = 0.0;
    let mut radii_out: Vec<f32> = Vec::with_capacity(radii.len() + 1);
    radii_out.push(first_knot_near_r_0_35_so_add_an_uncorrected_centre_knot);
    radii_out.extend(radii.iter().map(|r| *r as f32));
    let mut all_gains = Vec::with_capacity(gains.len() + 1);
    all_gains.push(1.0);
    all_gains.extend(gains);
    Some(Radial::Fuji {
        radii: radii_out,
        gains: all_gains,
    })
}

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
    let codes_seen_on_files_with_a_table_not_proof_of_corrected_raws = [257, 272];
    if !codes_seen_on_files_with_a_table_not_proof_of_corrected_raws.contains(&code) {
        return None;
    }
    let params = ifd.get_entry(ExifTag::VignettingCorrParams)?;
    let count_capped_at_32_samples_to_bound_the_map = 3..=33;
    if params.value_type() != 8 || !count_capped_at_32_samples_to_bound_the_map.contains(&params.count()) {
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
    if is_neutral(&gains, 1.001) {
        return None;
    }
    Some(Radial::Equal(gains))
}

fn is_neutral(gains: &[f32], largest_gain_below: f32) -> bool {
    gains.iter().copied().fold(1.0f32, f32::max) < largest_gain_below
}

fn olympus_gains(bytes: &[u8]) -> Option<Radial> {
    let (note, ip) = OlympusNote::image_processing(bytes)?;
    if note.entry(ip, OLYMPUS_IP_UNKNOWN_CURVES).is_some() {
        let other = note.shorts(ip, OLYMPUS_IP_UNKNOWN_CURVES)?;
        let trivial = |v: u16| other.iter().all(|x| *x == v);
        let skip_files_whose_unknown_curves_are_real_until_their_meaning_is_known =
            !trivial(OLYMPUS_UNITY) && !trivial(0);
        if skip_files_whose_unknown_curves_are_real_until_their_meaning_is_known {
            return None;
        }
    }
    let curve = note.shorts(ip, OLYMPUS_IP_VIGNETTING_GAINS)?;
    if !(3..=33).contains(&curve.len()) {
        return None;
    }
    let gains: Vec<f32> = curve
        .iter()
        .map(|v| *v as f32 / OLYMPUS_UNITY as f32)
        .collect();
    let zero_knots_mean_no_lens_data = (gains[0] - 1.0).abs() > 0.01;
    let up_to_u16_limit_since_real_corners_reach_3_76 = 0.25..=8.0;
    if zero_knots_mean_no_lens_data
        || gains
            .iter()
            .any(|g| !up_to_u16_limit_since_real_corners_reach_3_76.contains(g))
    {
        return None;
    }
    let e_pl5_third_party_ramp_up_to_1_002_is_not_a_correction = 1.01;
    if is_neutral(&gains, e_pl5_third_party_ramp_up_to_1_002_is_not_a_correction) {
        return None;
    }
    Some(Radial::Equal(gains))
}

struct OlympusNote<'a> {
    data: &'a [u8],
    big_endian: bool,
}

struct NoteEntry {
    typ: u16,
    count: u32,
    field: usize,
}

impl<'a> OlympusNote<'a> {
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
        const IMAGE_PROCESSING: u16 = 0x2040;
        const IFD: u16 = 13;
        const LONG: u16 = 4;
        const UNDEFINED: u16 = 7;
        let e = note.entry(ifd, IMAGE_PROCESSING)?;
        let value_field_holds_the_sub_ifd_offset = matches!((e.typ, e.count), (IFD | LONG, 1))
            || (e.typ == UNDEFINED && e.count > 4);
        if !value_field_holds_the_sub_ifd_offset {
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

    fn entry_count(&self, ifd: usize) -> Option<usize> {
        let n = self.u16(ifd)? as usize;
        let end = ifd.checked_add(2 + n * 12 + 4)?;
        (end <= self.data.len()).then_some(n)
    }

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

pub(crate) fn fuji_ifd(bytes: &[u8]) -> Option<IFD> {
    if !bytes.starts_with(b"FUJIFILM") {
        return None;
    }
    const RAF_FUJI_IFD_TIFF_POINTER_AT_SINCE_RAWLER_KEEPS_RAF_PARSING_PRIVATE: usize = 100;
    let base = raf_pointer_be_u32_regardless_of_tiff_endianness(
        bytes,
        RAF_FUJI_IFD_TIFF_POINTER_AT_SINCE_RAWLER_KEEPS_RAF_PARSING_PRIVATE,
    )?;
    let tiff = GenericTiffReader::new_with_buffer(bytes, base, 0, None).ok()?;
    let root = tiff.root_ifd();
    let mut cursor = Cursor::new(bytes);
    const FUJI_IFD_POINTER: u16 = 0xf000;
    let raw_four_bytes_since_rawler_reads_ifd_typed_values_as_a_byte = 4;
    let offset = root
        .get_entry_raw_with_len(
            FUJI_IFD_POINTER,
            &mut cursor,
            raw_four_bytes_since_rawler_reads_ifd_typed_values_as_a_byte,
        )
        .ok()??
        .get_force_u32(0);
    IFD::new(&mut cursor, offset, base, 0, root.endian, &[]).ok()
}

pub(crate) fn is_plain_tiff(buf: &[u8]) -> bool {
    matches!(
        buf.get(0..4),
        Some([b'I', b'I', 42, 0]) | Some([b'M', b'M', 0, 42])
    )
}

fn is_orf(buf: &[u8]) -> bool {
    matches!(buf.get(0..4), Some(b"IIRO") | Some(b"IIRS") | Some(b"MMOR"))
}

fn raf_pointer_be_u32_regardless_of_tiff_endianness(buf: &[u8], at: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sony_frame() -> Frame {
        Frame {
            sensor: [6048, 4024],
            crop_origin: [12, 12],
            crop: [6000, 4000],
            orientation: Orient::Normal,
        }
    }

    fn fuji_frame() -> Frame {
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
        assert_eq!(grid.points, [GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES, GRID_SIDE_FAR_FINER_THAN_SMOOTH_TABLES]);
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
        assert!(shading(&sony_file(&[2, 0], Some(257), true), &sony_frame()).is_none(), "count 2 means one sample; a second one does not exist");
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
        let mut other = sony_file(&SONY_VALUES, Some(257), true);
        let make_value_at = 18;
        other[make_value_at] = b'X';
        assert!(
            shading(&other, &sony_frame()).is_none(),
            "a non-SONY file with the same table is not used"
        );
    }

    fn sr(n: i32, d: i32, le: bool) -> Vec<u8> {
        [endian_u32(n as u32, le), endian_u32(d as u32, le)].concat()
    }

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
        let one_fuji_ifd_pointer_entry = 1;
        tiff.extend(endian_u16(one_fuji_ifd_pointer_entry, le));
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
        assert!(shading(&raf(&fuji_radii(), &falloff, 3816.0, true), &fuji_frame()).is_none(), "the full raw's half-diagonal (3816) is not the decoded crop's (3749)");
    }

    #[test]
    fn fuji_implausible_tables_are_ignored() {
        let mut unordered = fuji_radii();
        unordered.swap(2, 3);
        assert!(shading(&raf(&unordered, &FUJI_FALLOFF, 3749.0, true), &fuji_frame()).is_none());
        let mut dark = FUJI_FALLOFF;
        dark[8] = 1.0;
        assert!(shading(&raf(&fuji_radii(), &dark, 3749.0, true), &fuji_frame()).is_none());
    }

    fn olympus_frame() -> Frame {
        Frame {
            sensor: [4640, 3472],
            crop_origin: [8, 8],
            crop: [4608, 3456],
            orientation: Orient::Normal,
        }
    }

    const OLYMPUS_CURVE: [u16; 16] = [
        8208, 8249, 8337, 8458, 8614, 8808, 9033, 9297, 9601, 9929, 10293, 10736, 11204, 11776,
        12714, 14730,
    ];

    fn u16s(values: &[u16], le: bool) -> Vec<u8> {
        values.iter().flat_map(|v| endian_u16(*v, le)).collect()
    }

    fn olympus_note(curve: &[u16], other: Option<&[u16]>, om: bool, le: bool) -> Vec<u8> {
        olympus_note_with(curve, other, om, le, 13)
    }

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
        assert!(shading(&orf(&[0; 16], None, false, true), &olympus_frame()).is_none(), "no lens or a fixed-lens body: all zeros");
        assert!(shading(&orf(&[8192; 16], None, false, true), &olympus_frame()).is_none(), "e-5 (Four Thirds) writes unity knots");
        let ramp: Vec<u16> = (8193..=8208).collect();
        assert!(shading(&orf(&ramp, None, false, true), &olympus_frame()).is_none());
        let mut shifted = OLYMPUS_CURVE;
        shifted[0] = 9000;
        assert!(shading(&orf(&shifted, None, false, true), &olympus_frame()).is_none());
    }

    #[test]
    fn olympus_second_curve_gates_the_table() {
        let neutral = [8192u16; 64];
        for trivial in [neutral, [0; 64]] {
            assert!(
                shading(
                    &orf(&OLYMPUS_CURVE, Some(&trivial), false, true),
                    &olympus_frame()
                )
                .is_some()
            );
        }
        let mut other = neutral;
        other[15] = 10604;
        assert!(
            shading(
                &orf(&OLYMPUS_CURVE, Some(&other), false, true),
                &olympus_frame()
            )
            .is_none(),
            "E-M1 II with ShadingCompensation on: 0x080a holds a weaker curve whose role is unknown, so the file is skipped"
        );
    }

    #[test]
    fn malformed_olympus_makernotes_are_ignored() {
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[0] = b'X';
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[8] = b'X';
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        let image_processing_entry_value_field = 12 + 2 + 8;
        let ptr = image_processing_entry_value_field;
        note[ptr..ptr + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        let ip = 12 + 2 + 12 + 4;
        let vignetting_gains_entry_value_field = ip + 2 + 8;
        let values = vignetting_gains_entry_value_field;
        let len = note.len() as u32;
        note[values..values + 4].copy_from_slice(&(len - 30).to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
        let mut note = olympus_note(&OLYMPUS_CURVE, None, false, true);
        note[ip..ip + 2].copy_from_slice(&1000u16.to_le_bytes());
        assert!(shading(&orf_with_note(note, true), &olympus_frame()).is_none());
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
