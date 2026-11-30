//! Camera raw decoding (via `rawler`) into the core's source representation.
//!
//! Color-filter-array sensors (Bayer, X-Trans) become a `Mosaic`: black-subtracted, normalized so white = 1.0, cropped
//! to the camera's recommended area and rotated by the file's orientation. Demosaic,
//! white balance and the camera matrix then run in the core's raw block on the GPU;
//! the demosaic algorithm is a user-selectable tool.
//! Linear (already demosaiced) DNGs and monochrome sensors become RGB sources.

use crate::color::Primaries;
use crate::edit::SourceId;
use crate::geom::{Mat3, Size};
use crate::io::{Cfa, IoError, Mosaic, SourceImage, SourcePixels, check_megapixels};
use rawler::RawImage;
use rawler::decoders::{Orientation, RawDecodeParams};
use rawler::imgop::xyz::Illuminant;
use rawler::rawimage::RawPhotometricInterpretation;
use rawler::rawsource::RawSource;
use std::sync::Arc;

/// Decodes `bytes` as a camera raw file. `Ok(None)` means "not a raw file rawler knows".
pub fn decode(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
) -> Result<Option<SourceImage>, IoError> {
    decode_with_limit(id, content_hash, bytes, SourceImage::DEFAULT_MAX_MEGAPIXELS)
}

/// `decode` with an explicit megapixel limit (`0` disables it). Decoder panics on
/// malformed files become `Err` instead of unwinding through the engine.
pub fn decode_with_limit(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    decode_source(
        RawSource::new_from_shared_vec(bytes),
        id,
        content_hash,
        max_megapixels,
    )
}

/// Like `decode_with_limit`, but for bytes that are already shared as a slice
/// (`SourceIo::bytes`). Rawler still needs an owned buffer, so this copies once; callers
/// that have a `Vec` should use `decode_with_limit` to skip that copy.
pub(crate) fn decode_shared(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<[u8]>,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    decode_source(
        RawSource::new_from_slice(&bytes),
        id,
        content_hash,
        max_megapixels,
    )
}

fn decode_source(
    src: RawSource,
    id: SourceId,
    content_hash: u64,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rawler::decode(&src, &RawDecodeParams::default())
    }));
    let raw = match decoded {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => return Ok(None),
        Err(_) => {
            return Err(IoError::Decode("raw decoder panicked on this file".into()));
        }
    };
    check_megapixels(
        raw.width.try_into().unwrap_or(u32::MAX),
        raw.height.try_into().unwrap_or(u32::MAX),
        max_megapixels,
    )?;
    convert(raw, id, content_hash).map(Some)
}

/// Linear sRGB (D65) → XYZ.
fn srgb_to_xyz() -> Mat3 {
    Primaries::REC709.to_xyz()
}

/// White-balanced camera RGB → XYZ (D65), dcraw-style: the camera matrix is normalized
/// so a neutral (white-balanced) camera value maps to the D65 white.
fn cam_to_xyz(raw: &RawImage) -> Mat3 {
    let pick = raw
        .color_matrix_find_first([
            Illuminant::D65,
            Illuminant::Daylight,
            Illuminant::D55,
            Illuminant::D50,
        ])
        .map(|(_, m)| m)
        .or_else(|| raw.color_matrix.values().next().cloned())
        .filter(|m| m.len() >= 9);
    let Some(m) = pick else { return srgb_to_xyz() };
    let xyz_to_cam = Mat3([0, 1, 2].map(|r| [0, 1, 2].map(|c| m[r * 3 + c] as f64)));
    let mut srgb_to_cam = xyz_to_cam.mul(&srgb_to_xyz());
    for row in srgb_to_cam.0.iter_mut() {
        let s: f64 = row.iter().sum();
        if s.abs() > 1e-9 {
            row.iter_mut().for_each(|v| *v /= s);
        }
    }
    match srgb_to_cam.inverse() {
        Some(cam_to_srgb) => srgb_to_xyz().mul(&cam_to_srgb),
        None => srgb_to_xyz(),
    }
}

/// As-shot white balance, normalized to green = 1. Falls back to neutral.
fn white_balance(raw: &RawImage) -> [f32; 3] {
    let wb = raw.wb_coeffs;
    if wb[..3].iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return [1.0; 3];
    }
    [wb[0] / wb[1], 1.0, wb[2] / wb[1]]
}

/// Maps an output pixel to its source pixel.
type PixelMap = Box<dyn Fn(usize, usize) -> (usize, usize)>;

/// Output pixel (x, y) → source pixel, for an image of source size (w, h).
fn orient(o: Orientation, w: usize, h: usize) -> (usize, usize, PixelMap) {
    match o {
        Orientation::HorizontalFlip => (w, h, Box::new(move |x, y| (w - 1 - x, y))),
        Orientation::Rotate180 => (w, h, Box::new(move |x, y| (w - 1 - x, h - 1 - y))),
        Orientation::VerticalFlip => (w, h, Box::new(move |x, y| (x, h - 1 - y))),
        Orientation::Transpose => (h, w, Box::new(|x, y| (y, x))),
        Orientation::Rotate90 => (h, w, Box::new(move |x, y| (y, h - 1 - x))),
        Orientation::Transverse => (h, w, Box::new(move |x, y| (w - 1 - y, h - 1 - x))),
        Orientation::Rotate270 => (h, w, Box::new(move |x, y| (w - 1 - y, x))),
        Orientation::Normal | Orientation::Unknown => (w, h, Box::new(|x, y| (x, y))),
    }
}

fn convert(raw: RawImage, id: SourceId, content_hash: u64) -> Result<SourceImage, IoError> {
    let fail = |m: String| IoError::Decode(m);
    let data = raw.data.as_f32();
    let (fw, cpp) = (raw.width, raw.cpp);
    // Recommended crop, else the active (non-masked) area, else everything.
    let (x0, y0, w, h) = match raw.crop_area.or(raw.active_area) {
        Some(r) => (r.p.x, r.p.y, r.d.w, r.d.h),
        None => (0, 0, raw.width, raw.height),
    };
    if x0 + w > raw.width || y0 + h > raw.height || w == 0 || h == 0 {
        return Err(fail(format!(
            "raw crop {x0},{y0} {w}×{h} outside the {}×{} sensor",
            raw.width, raw.height
        )));
    }
    let bl = &raw.blacklevel;
    let black = |x: usize, y: usize, c: usize| -> f32 {
        if bl.levels.len() == 1 {
            return bl.levels[0].as_f32();
        }
        let i = ((y % bl.height) * bl.width + (x % bl.width)) * bl.cpp + c.min(bl.cpp - 1);
        bl.levels.get(i).map(|r| r.as_f32()).unwrap_or(0.0)
    };
    let white = |c: usize| -> f32 {
        let wl = &raw.whitelevel.0;
        *wl.get(c).or(wl.first()).unwrap_or(&65535) as f32
    };
    let norm = |v: f32, b: f32, wv: f32| ((v - b) / (wv - b).max(1.0)).max(0.0);
    let (ow, oh, map) = orient(raw.orientation, w, h);
    let size = Size::new(ow as u32, oh as u32);
    let wb = white_balance(&raw);
    let cam = cam_to_xyz(&raw);

    let pixels = match &raw.photometric {
        RawPhotometricInterpretation::Cfa(cfg) if cpp == 1 => {
            let cfa = &cfg.cfa;
            let max = Cfa::MAX as usize;
            if cfa.width > max || cfa.height > max || !cfa.is_rgb() {
                return Err(fail(format!(
                    "unsupported CFA pattern `{}` ({}×{}); RGB patterns up to {max}×{max} are supported",
                    cfa.name, cfa.width, cfa.height
                )));
            }
            let color = |sx: usize, sy: usize| cfa.color_at(y0 + sy, x0 + sx).min(2);
            let mut out = Vec::with_capacity(ow * oh);
            for y in 0..oh {
                for x in 0..ow {
                    let (sx, sy) = map(x, y);
                    let (ax, ay) = (x0 + sx, y0 + sy);
                    let c = color(sx, sy);
                    out.push(norm(data[ay * fw + ax], black(ax, ay, 0), white(c)));
                }
            }
            // The pattern in output (oriented) coordinates; transposing orientations swap
            // its width and height. Flips keep it periodic, so one period is enough.
            let transposed = matches!(
                raw.orientation,
                Orientation::Transpose
                    | Orientation::Rotate90
                    | Orientation::Transverse
                    | Orientation::Rotate270
            );
            let (pw, ph) = if transposed {
                (cfa.height, cfa.width)
            } else {
                (cfa.width, cfa.height)
            };
            let mut colors = Vec::with_capacity(pw * ph);
            for r in 0..ph {
                for c in 0..pw {
                    let (sx, sy) = map(c, r);
                    colors.push(color(sx, sy) as u8);
                }
            }
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::new(pw as u32, ph as u32, colors),
                data: out,
                wb,
                cam_to_xyz: cam,
            })
        }
        RawPhotometricInterpretation::LinearRaw if cpp >= 3 => {
            // Already demosaiced camera RGB: apply WB + camera matrix here, store as Rec.2020.
            let to_2020 = Primaries::REC2020.to_xyz().inverse().unwrap().mul(&cam);
            let mut out = Vec::with_capacity(ow * oh);
            for y in 0..oh {
                for x in 0..ow {
                    let (sx, sy) = map(x, y);
                    let (ax, ay) = (x0 + sx, y0 + sy);
                    let i = (ay * fw + ax) * cpp;
                    let c: [f64; 3] = std::array::from_fn(|k| {
                        (norm(data[i + k], black(ax, ay, k), white(k)) * wb[k]) as f64
                    });
                    let v = to_2020.apply(c);
                    out.push([v[0] as f32, v[1] as f32, v[2] as f32, 1.0]);
                }
            }
            return Ok(SourceImage {
                id,
                content_hash,
                size,
                primaries: Primaries::REC2020,
                pixels: SourcePixels::Rgb(out),
            });
        }
        RawPhotometricInterpretation::BlackIsZero if cpp == 1 => {
            let mut out = Vec::with_capacity(ow * oh);
            for y in 0..oh {
                for x in 0..ow {
                    let (sx, sy) = map(x, y);
                    let (ax, ay) = (x0 + sx, y0 + sy);
                    let v = norm(data[ay * fw + ax], black(ax, ay, 0), white(0));
                    out.push([v, v, v, 1.0]);
                }
            }
            SourcePixels::Rgb(out)
        }
        other => {
            return Err(fail(format!(
                "unsupported raw layout {other:?} with {cpp} components"
            )));
        }
    };
    Ok(SourceImage {
        id,
        content_hash,
        size,
        primaries: Primaries::REC709,
        pixels,
    })
}
