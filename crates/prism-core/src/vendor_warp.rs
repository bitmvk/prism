//! Lens distortion and lateral chromatic aberration from manufacturer makernotes.
//!
//! DNGs carry their lens warp as opcodes (see [`crate::dng`]); Sony ARW and Fujifilm RAF
//! files carry radial tables written by the camera body for the mounted lens:
//!
//! * Sony ARW, in the raw SubIFD:
//!   - `DistortionCorrParams` (0x7037): a count `n` (16 on full-frame files, 11 on APS-C
//!     and 1"), then `n` signed 16-bit knots of a spline at equally spaced radii from the
//!     optical centre (`r = 0`) to the corner of the decoded frame (`r = 1`). The captured
//!     radius is `r · (1 + f(r) / 2^14)`.
//!   - `ChromaticAberrationCorrParams` (0x7035): a count `2m`, then `m` red and `m` blue
//!     knots in 2^-21 units, scaling the red and blue radii relative to green.
//!   - The sibling setting tags gate the tables: distortion is used only when
//!     `DistortionCorrection` (0x7036) is 17, CA only when `ChromaticAberrationCorrection`
//!     (0x7034) is 1. Bodies with distortion compensation off write 0 and still store a
//!     table; their own JPEGs are uncorrected, so the table is not applied either.
//! * Fujifilm RAF, in the FujiIFD:
//!   - `GeometricDistortionParams` (0xf00b): a scale rational (the decoded frame's
//!     half-diagonal / 9), nine radii as fractions of the half-diagonal (at `√(k/8)`, so
//!     evenly spaced in `r²`), and nine distortion percentages: the captured radius is
//!     `r · (1 + d(r) / 100)`.
//!   - `ChromaticAberrationParams` (0xf00f): the same scale and radii, nine red and nine
//!     blue fractions scaling the red and blue radii relative to green, and the scale again.
//!   - Values are interpolated linearly in `r²`, extrapolated past the first and last knot.
//!
//! Both makes frame their corrected JPEG so it has no blank edges; the warp is normalised the
//! same way ([`crate::warp::fill_frame`], as DNG warps are). On the samples below that
//! reproduces the cameras' framing.
//!
//! Checked against the embedded JPEGs of raw.pixls.us samples: Sony ILCE-7RM4, ILCE-6400,
//! DSC-RX100M7 (distortion code 17: JPEG corrected, and the warp matches it), ILCE-7M3 and
//! ILCE-7RM5 in APS-C crop (code 0: JPEG uncorrected, CA only applied), Fujifilm X-T4, X-S10,
//! X-T30 and X-H1 (a zero distortion table with the XF23mmF2).
//!
//! Known limits: the Sony setting codes are taken from those samples (17 and 0 for
//! distortion, 1 for CA); other codes, which other bodies or firmware may write, leave that
//! table unused. A table on a body whose compensation was switched off (code 0) is not
//! applied, following that body's own JPEG. The Fujifilm model was derived from the tag
//! layout and fitted against the JPEGs; no published specification confirms it.
//!
//! Format notes are independent implementations from public descriptions: ExifTool's
//! tag-name documentation (Sony 0x7034–0x7037, FujiFilm 0xf00b/0xf00f), the public Sony
//! spline write-up at <https://discuss.pixls.us/t/sony-raw-chromatic-aberration-correction-model/21153>
//! and the stannum.io description of the same model, and measurement against the cameras'
//! embedded JPEGs on raw.pixls.us samples (Sony A7R IV/A6400/RX100 VII, Fujifilm X-T4/X-S10/
//! X-T30). No GPL/LGPL parser, correction or lens-model code was read or translated.

use crate::io::LensWarp;
use crate::makernote::Frame;
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{Entry, GenericTiffReader, IFD, Value};
use rawler::tags::ExifTag;
use std::io::Cursor;

/// Sony's distortion spline is in 2^-14 units, its CA splines in 2^-21.
const SONY_DISTORTION_SCALE: f64 = 1.0 / 16384.0;
const SONY_CA_SCALE: f64 = 1.0 / 2097152.0;
/// `DistortionCorrection` (0x7036) and `ChromaticAberrationCorrection` (0x7034) codes on
/// files whose tables describe the correction the body applies to its JPEG.
const SONY_DISTORTION_ON: u32 = 17;
const SONY_CA_ON: u32 = 1;
/// Fujifilm's tables have nine radial knots.
const FUJI_KNOTS: usize = 9;

/// The lens warp a native raw's makernote describes for `frame`, or `None` when the file is
/// not a format this module knows or its tables are missing, switched off or implausible.
pub(crate) fn lens_warp(bytes: &[u8], frame: &Frame) -> Option<LensWarp> {
    let model = if bytes.starts_with(b"FUJIFILM") {
        fuji(bytes, frame)?
    } else if crate::makernote::is_plain_tiff(bytes) {
        sony(bytes)?
    } else {
        return None;
    };
    model.fill_frame(frame.crop)
}

/// A radial curve over the corrected radius (1 = the frame corner).
enum Curve {
    /// Catmull-Rom spline through equally spaced knots from the centre to the corner,
    /// clamped at both ends.
    Spline(Vec<f64>),
    /// Piecewise linear in `r²` through `(r2[i], v[i])`, extrapolated past both ends.
    Squared { r2: Vec<f64>, v: Vec<f64> },
}

impl Curve {
    fn at(&self, r: f64) -> f64 {
        match self {
            Curve::Spline(k) => {
                let n = k.len();
                let t = (r * (n - 1) as f64).clamp(0.0, (n - 1) as f64);
                let i = (t.floor() as usize).min(n - 2);
                let f = t - i as f64;
                let p = |j: isize| k[j.clamp(0, n as isize - 1) as usize];
                let i = i as isize;
                let (p0, p1, p2, p3) = (p(i - 1), p(i), p(i + 1), p(i + 2));
                0.5 * (2.0 * p1
                    + (p2 - p0) * f
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f * f
                    + (3.0 * p1 - p0 - 3.0 * p2 + p3) * f * f * f)
            }
            Curve::Squared { r2, v } => {
                let x = r * r;
                let n = r2.len();
                let i = (1..n - 1).find(|&i| x < r2[i]).unwrap_or(n - 1) - 1;
                v[i] + (v[i + 1] - v[i]) * (x - r2[i]) / (r2[i + 1] - r2[i])
            }
        }
    }
}

/// Radial scale factors above unity: the captured radius of plane `p` at corrected radius
/// `r` is `r · (1 + distortion(r)) · (1 + ca[p](r))`, with no CA term for green.
struct Model {
    distortion: Option<Curve>,
    /// Red and blue.
    ca: Option<[Curve; 2]>,
}

impl Model {
    fn ratio(&self, plane: usize, r: f64) -> f64 {
        let d = self.distortion.as_ref().map_or(0.0, |c| c.at(r));
        let ca = match (&self.ca, plane) {
            (Some([red, _]), 0) => red.at(r),
            (Some([_, blue]), 2) => blue.at(r),
            _ => 0.0,
        };
        (1.0 + d) * (1.0 + ca)
    }

    /// The warp over a frame of `size`, normalised to fill it ([`crate::warp::fill_frame`]).
    fn fill_frame(&self, size: [u32; 2]) -> Option<LensWarp> {
        if size[0] < 2 || size[1] < 2 {
            return None;
        }
        crate::warp::fill_frame([0.5, 0.5], size.map(|v| v as f64), |p, r| self.ratio(p, r))
    }
}

// ---------------------------------------------------------------------------------------
// Sony ARW

fn sony(bytes: &[u8]) -> Option<Model> {
    let tiff = GenericTiffReader::new(&mut Cursor::new(bytes), 0, 0, None, &[]).ok()?;
    let make = tiff.get_entry(ExifTag::Make)?.value.as_string()?;
    if !make.trim_matches(['\0', ' ']).eq_ignore_ascii_case("SONY") {
        return None;
    }
    // A table is used when its setting tag (in the same IFD, or anywhere) has the code.
    let table = |params: ExifTag, setting: ExifTag, on: u32, planes: usize| {
        let ifd = tiff.find_first_ifd_with_tag(params)?;
        let code = ifd.get_entry(setting).or_else(|| tiff.get_entry(setting))?;
        let code = match code.value_type() {
            3 => code.value.force_u16(0) as u32,
            4 => code.value.force_u32(0),
            _ => return None,
        };
        if code != on {
            return None;
        }
        sony_knots(ifd.get_entry(params)?, planes)
    };
    let distortion = table(
        ExifTag::DistortionCorrParams,
        ExifTag::DistortionCorrection,
        SONY_DISTORTION_ON,
        1,
    )
    .map(|mut k| {
        let k = k.remove(0);
        Curve::Spline(k.iter().map(|v| v * SONY_DISTORTION_SCALE).collect())
    });
    let ca = table(
        ExifTag::ChromaticAberrationCorrParams,
        ExifTag::ChromaticAberrationCorrection,
        SONY_CA_ON,
        2,
    )
    .and_then(|k| {
        let curves = k
            .into_iter()
            .map(|k| Curve::Spline(k.iter().map(|v| v * SONY_CA_SCALE).collect()));
        // Red, then blue.
        <[Curve; 2]>::try_from(curves.collect::<Vec<_>>()).ok()
    });
    (distortion.is_some() || ca.is_some()).then_some(Model { distortion, ca })
}

/// A Sony params tag: a count, then that many signed 16-bit values (zero-padded to the tag
/// length), split into `planes` equal spline tables of at least two knots each.
fn sony_knots(entry: &Entry, planes: usize) -> Option<Vec<Vec<f64>>> {
    if entry.value_type() != 8 || !(3..=65).contains(&entry.count()) {
        return None;
    }
    let values: Vec<f64> = (0..entry.count() as usize)
        .map(|i| entry.value.force_i16(i) as f64)
        .collect();
    let (&count, rest) = values.split_first()?;
    let count = count as usize;
    if count > rest.len() || !count.is_multiple_of(planes) || count / planes < 2 {
        return None;
    }
    Some(
        rest[..count]
            .chunks(count / planes)
            .map(<[f64]>::to_vec)
            .collect(),
    )
}

// ---------------------------------------------------------------------------------------
// Fujifilm RAF

fn fuji(bytes: &[u8], frame: &Frame) -> Option<Model> {
    let ifd = crate::makernote::fuji_ifd(bytes)?;
    let [cw, ch] = frame.crop.map(|v| v as f64);
    let half_diag = 0.5 * cw.hypot(ch);
    let distortion =
        fuji_table(&ifd, 0xf00b, 1 + 2 * FUJI_KNOTS, half_diag).map(|(r2, v)| Curve::Squared {
            r2,
            v: v[..FUJI_KNOTS].iter().map(|d| d / 100.0).collect(),
        });
    let ca = fuji_table(&ifd, 0xf00f, 2 + 3 * FUJI_KNOTS, half_diag).map(|(r2, v)| {
        [0, 1].map(|c| Curve::Squared {
            r2: r2.clone(),
            v: v[c * FUJI_KNOTS..(c + 1) * FUJI_KNOTS].to_vec(),
        })
    });
    (distortion.is_some() || ca.is_some()).then_some(Model { distortion, ca })
}

/// A Fujifilm radial table of `len` signed rationals: the scale, nine radii and the values
/// after them. Returns the squared radii and the values (finite, at least nine of them), or
/// `None` when the table is missing, malformed or for another frame size.
fn fuji_table(ifd: &IFD, tag: u16, len: usize, half_diag: f64) -> Option<(Vec<f64>, Vec<f64>)> {
    let Value::SRational(values) = &ifd.get_entry(tag)?.value else {
        return None;
    };
    if values.len() != len {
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
    if values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    // The scale is the decoded frame's half-diagonal / 9 (as for VignettingParams), so a
    // table from another sensor or crop never lands in the wrong place.
    if (values[0] * FUJI_KNOTS as f64 - half_diag).abs() > half_diag * 0.005 {
        return None;
    }
    let radii = &values[1..=FUJI_KNOTS];
    if radii[0] <= 0.0 || radii.windows(2).any(|w| w[1] <= w[0]) {
        return None;
    }
    let rest = values[1 + FUJI_KNOTS..].to_vec();
    Some((radii.iter().map(|r| r * r).collect(), rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::Orient;

    fn frame(w: u32, h: u32) -> Frame {
        Frame {
            sensor: [w + 32, h + 24],
            crop_origin: [12, 12],
            crop: [w, h],
            orientation: Orient::Normal,
        }
    }

    /// The largest ratio of any plane on the edge of a `size` frame is 1 (a hair under).
    fn assert_fills(w: &LensWarp, size: [f32; 2]) {
        let nearest = size[0].min(size[1]) / size[0].hypot(size[1]);
        let edge = (0..=400)
            .map(|i| nearest + (1.0 - nearest) * i as f32 / 400.0)
            .flat_map(|r| (0..3).map(move |p| (p, r)))
            .map(|(p, r)| w.ratio(p, r))
            .fold(f32::MIN, f32::max);
        assert!(edge <= 1.0 && edge > 1.0 - 1e-4, "{edge}");
    }

    // Minimal TIFF writer: entries are (tag, type, count, value bytes).
    type RawEntry = (u16, u16, u32, Vec<u8>);

    fn u16b(v: u16, le: bool) -> [u8; 2] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    fn u32b(v: u32, le: bool) -> [u8; 4] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    /// An IFD placed at `start` (offsets relative to the TIFF header), then its data.
    fn ifd_at(entries: &[RawEntry], start: usize, le: bool) -> Vec<u8> {
        let mut out = u16b(entries.len() as u16, le).to_vec();
        let data_at = start + 2 + entries.len() * 12 + 4;
        let mut data = Vec::new();
        for (tag, typ, count, bytes) in entries {
            out.extend(u16b(*tag, le));
            out.extend(u16b(*typ, le));
            out.extend(u32b(*count, le));
            if bytes.len() <= 4 {
                let mut v = bytes.clone();
                v.resize(4, 0);
                out.extend(v);
            } else {
                out.extend(u32b((data_at + data.len()) as u32, le));
                data.extend(bytes);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            }
        }
        out.extend(u32b(0, le));
        out.extend(data);
        out
    }

    fn header(le: bool) -> Vec<u8> {
        let mut f = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        f.extend(u32b(8, le));
        f
    }

    fn sshorts(v: &[i16], le: bool) -> Vec<u8> {
        v.iter().flat_map(|x| u16b(*x as u16, le)).collect()
    }

    /// A Sony ARW-like TIFF: IFD0 (Make, SubIFD) and a raw SubIFD with the distortion and
    /// CA settings and tables.
    fn sony_file(distortion: (u16, &[i16]), ca: (u16, &[i16]), make: &[u8], le: bool) -> Vec<u8> {
        let sub_off = 8 + 2 + 2 * 12 + 4;
        let mut f = header(le);
        f.extend(ifd_at(
            &[
                (0x010f, 2, make.len() as u32, make.to_vec()),
                (0x014a, 4, 1, u32b(sub_off as u32, le).to_vec()),
            ],
            8,
            le,
        ));
        assert_eq!(f.len(), sub_off);
        f.extend(ifd_at(
            &[
                (0x7034, 3, 1, u16b(ca.0, le).to_vec()),
                (0x7035, 8, ca.1.len() as u32, sshorts(ca.1, le)),
                (0x7036, 3, 1, u16b(distortion.0, le).to_vec()),
                (
                    0x7037,
                    8,
                    distortion.1.len() as u32,
                    sshorts(distortion.1, le),
                ),
            ],
            sub_off,
            le,
        ));
        f
    }

    // ILCE-7RM4 with the FE 24-70mm F4 at 25mm (raw.pixls.us sample).
    const SONY_DISTORTION: [i16; 17] = [
        16, 7, 0, -20, -47, -86, -133, -192, -255, -327, -399, -474, -543, -609, -663, -708, -728,
    ];
    const SONY_CA: [i16; 33] = [
        32, 1152, 1280, 1280, 1280, 1408, 1408, 1408, 1408, 1280, 1408, 1408, 1408, 1536, 1536,
        1664, 1664, 384, 256, 128, 0, 0, 0, 0, 0, 0, 0, -128, -128, -256, -384, -384, -640,
    ];

    #[test]
    fn sony_tables_become_a_frame_filling_warp() {
        let file = sony_file((17, &SONY_DISTORTION), (1, &SONY_CA), b"SONY", true);
        let w = lens_warp(&file, &frame(9504, 6336)).expect("sony warp");
        assert_eq!(w.centre, [0.5, 0.5]);
        // g(r) = 1 + spline / 2^14; the knots sit at r = i / 15.
        let g = |i: usize| 1.0 + SONY_DISTORTION[1 + i] as f64 / 16384.0;
        // Green follows g relative to the centre; the whole warp fills the frame.
        let rel = w.ratio(1, 1.0) as f64 / w.ratio(1, 0.0) as f64;
        assert!((rel - g(15) / g(0)).abs() < 1e-5, "{rel}");
        assert_fills(&w, [9504.0, 6336.0]);
        // Red and blue scale green by 1 + knot / 2^21.
        let red = 1.0 + 1664.0 / 2097152.0;
        let blue = 1.0 - 640.0 / 2097152.0;
        assert!((w.ratio(0, 1.0) / w.ratio(1, 1.0) - red as f32).abs() < 1e-6);
        assert!((w.ratio(2, 1.0) / w.ratio(1, 1.0) - blue as f32).abs() < 1e-6);
        // Big-endian files read the same.
        let be = sony_file((17, &SONY_DISTORTION), (1, &SONY_CA), b"SONY", false);
        assert_eq!(lens_warp(&be, &frame(9504, 6336)), Some(w));
    }

    #[test]
    fn sony_settings_gate_each_table() {
        let f = frame(6000, 4000);
        // Distortion compensation off: CA only, and with no distortion nothing is rescaled.
        let w = lens_warp(
            &sony_file((0, &SONY_DISTORTION), (1, &SONY_CA), b"SONY", true),
            &f,
        )
        .expect("ca only");
        assert!((w.ratio(1, 0.7) - w.ratio(1, 0.0)).abs() < 1e-6);
        assert!(w.ratio(0, 1.0) > w.ratio(1, 1.0));
        // CA off: distortion only, every plane alike.
        let w = lens_warp(
            &sony_file((17, &SONY_DISTORTION), (0, &SONY_CA), b"SONY", true),
            &f,
        )
        .expect("distortion only");
        assert_eq!(w.ratio(0, 0.9), w.ratio(1, 0.9));
        assert_eq!(w.ratio(2, 0.9), w.ratio(1, 0.9));
        // Both off, or another make.
        assert!(
            lens_warp(
                &sony_file((0, &SONY_DISTORTION), (0, &SONY_CA), b"SONY", true),
                &f
            )
            .is_none()
        );
        assert!(
            lens_warp(
                &sony_file((17, &SONY_DISTORTION), (1, &SONY_CA), b"OTHR", true),
                &f
            )
            .is_none()
        );
    }

    #[test]
    fn malformed_sony_tables_are_skipped() {
        let f = frame(6000, 4000);
        // A count beyond the stored values, an odd CA count, a single knot.
        let mut long = SONY_DISTORTION;
        long[0] = 40;
        assert!(lens_warp(&sony_file((17, &long), (0, &SONY_CA), b"SONY", true), &f).is_none());
        let mut odd = SONY_CA;
        odd[0] = 31;
        assert!(
            lens_warp(
                &sony_file((0, &SONY_DISTORTION), (1, &odd), b"SONY", true),
                &f
            )
            .is_none()
        );
        assert!(lens_warp(&sony_file((17, &[1, 5]), (0, &SONY_CA), b"SONY", true), &f).is_none());
        // A table whose captured radius folds back is implausible.
        let mut fold = SONY_DISTORTION;
        fold[16] = -16000;
        assert!(lens_warp(&sony_file((17, &fold), (0, &SONY_CA), b"SONY", true), &f).is_none());
        // Truncated files never panic; cut inside the headers they have no warp.
        let file = sony_file((17, &SONY_DISTORTION), (1, &SONY_CA), b"SONY", true);
        for cut in 0..file.len() {
            let w = lens_warp(&file[..cut], &f);
            assert!(cut > 60 || w.is_none(), "cut {cut}");
        }
    }

    fn srational(n: f64, d: i32, le: bool) -> Vec<u8> {
        [
            u32b((n * d as f64).round() as i32 as u32, le),
            u32b(d as u32, le),
        ]
        .concat()
    }

    /// A minimal RAF: header, big-endian pointer at 100 to the FujiIFD TIFF, whose 0xf000
    /// IFD holds `entries` (tag, values as signed rationals).
    fn raf(entries: &[(u16, Vec<f64>)], le: bool) -> Vec<u8> {
        let mut file = vec![0u8; 0x200];
        file[0..8].copy_from_slice(b"FUJIFILM");
        file[100..104].copy_from_slice(&0x200u32.to_be_bytes());
        let fuji_ifd_off = 8 + 2 + 12 + 4;
        let mut tiff = header(le);
        tiff.extend(u16b(1, le));
        tiff.extend(u16b(0xf000, le));
        tiff.extend(u16b(13, le));
        tiff.extend(u32b(1, le));
        tiff.extend(u32b(fuji_ifd_off as u32, le));
        tiff.extend(u32b(0, le));
        let raw: Vec<RawEntry> = entries
            .iter()
            .map(|(tag, v)| {
                let bytes = v.iter().flat_map(|x| srational(*x, 1 << 16, le)).collect();
                (*tag, 10, v.len() as u32, bytes)
            })
            .collect();
        tiff.extend(ifd_at(&raw, fuji_ifd_off, le));
        file.extend(tiff);
        file
    }

    /// X-T4 with the XF16-55mm at 16mm (raw.pixls.us sample), frame 6240×4160.
    fn fuji_tables() -> Vec<(u16, Vec<f64>)> {
        let scale = 0.5 * 6240f64.hypot(4160.0) / 9.0;
        let radii: Vec<f64> = (1..=9).map(|k| (k as f64 / 8.0).sqrt()).collect();
        let d = [
            -1.17252, -2.35466, -3.45811, -4.43468, -5.27472, -5.91879, -6.32837, -6.42635,
            -6.42635,
        ];
        let red = [
            -3e-5, -9e-5, -0.00015, -0.00021, -0.00027, -0.00034, -0.00046, -0.00061, -0.00061,
        ];
        let blue = [
            0.0007, 0.00079, 0.00089, 0.00095, 0.00104, 0.00113, 0.00122, 0.00143, 0.00143,
        ];
        let mut dist = vec![scale];
        dist.extend(&radii);
        dist.extend(d);
        let mut ca = vec![scale];
        ca.extend(&radii);
        ca.extend(red);
        ca.extend(blue);
        ca.push(scale);
        vec![(0xf00b, dist), (0xf00f, ca)]
    }

    #[test]
    fn fuji_tables_become_a_frame_filling_warp() {
        let f = frame(6240, 4160);
        let w = lens_warp(&raf(&fuji_tables(), true), &f).expect("fuji warp");
        assert_fills(&w, [6240.0, 4160.0]);
        let nearest = 4160.0 / 6240f32.hypot(4160.0);
        // Green is 1 + d/100, d linear in r² between the knots, up to the common factor.
        let at = |r2: f64| {
            // d at the nearest edge: linear in r² between the knots around it.
            let k: Vec<f64> = (1..=9).map(|k| k as f64 / 8.0).collect();
            let d = [
                -1.17252, -2.35466, -3.45811, -4.43468, -5.27472, -5.91879, -6.32837, -6.42635,
                -6.42635,
            ];
            let i = (1..8).find(|&i| r2 < k[i]).unwrap_or(8) - 1;
            1.0 + (d[i] + (d[i + 1] - d[i]) * (r2 - k[i]) / (k[i + 1] - k[i])) / 100.0
        };
        let rel = w.ratio(1, 1.0) as f64 / w.ratio(1, nearest) as f64;
        assert!(
            (rel - at(1.0) / at((nearest as f64).powi(2))).abs() < 1e-4,
            "{rel}"
        );
        // CA scales red and blue relative to green.
        assert!((w.ratio(2, 1.0) / w.ratio(1, 1.0) - 1.00143).abs() < 1e-5);
        assert!((w.ratio(0, 1.0) / w.ratio(1, 1.0) - (1.0 - 0.00061)).abs() < 1e-5);
        // Big-endian files read the same.
        assert_eq!(lens_warp(&raf(&fuji_tables(), false), &f), Some(w));
    }

    #[test]
    fn fuji_tables_for_another_frame_or_malformed_are_skipped() {
        let f = frame(6240, 4160);
        // Another sensor size: the scale does not match the half-diagonal.
        assert!(lens_warp(&raf(&fuji_tables(), true), &frame(6000, 4000)).is_none());
        // Each table works alone.
        let t = fuji_tables();
        let dist_only = lens_warp(&raf(&t[..1], true), &f).expect("distortion only");
        assert_eq!(dist_only.ratio(0, 0.8), dist_only.ratio(1, 0.8));
        let ca_only = lens_warp(&raf(&t[1..], true), &f).expect("ca only");
        assert!((ca_only.ratio(1, 0.8) - ca_only.ratio(1, 0.0)).abs() < 1e-6);
        // Unordered radii, a wrong length, a zero denominator.
        let mut bad = fuji_tables();
        bad[0].1.swap(2, 3);
        bad.truncate(1);
        assert!(lens_warp(&raf(&bad, true), &f).is_none());
        let mut short = fuji_tables();
        short[0].1.pop();
        short.truncate(1);
        assert!(lens_warp(&raf(&short, true), &f).is_none());
        let mut file = raf(&fuji_tables()[..1], true);
        let n = file.len();
        file[n - 4..].copy_from_slice(&[0; 4]); // last rational's denominator
        assert!(lens_warp(&file, &f).is_none());
        // Truncated (never panics; no warp when cut inside the headers) and non-raw input.
        let file = raf(&fuji_tables(), true);
        for cut in 0..file.len() {
            let w = lens_warp(&file[..cut], &f);
            assert!(cut > 0x230 || w.is_none(), "cut {cut}");
        }
        assert!(lens_warp(b"not a raw file", &f).is_none());
    }
}
