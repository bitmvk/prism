//! DNG opcode lists → lens corrections:
//! - [`GainMap`] from the `GainMap` opcode (ID 9) that phones and some cameras use for lens
//!   shading (often one map per Bayer site), and from `FixVignetteRadial` (ID 3);
//! - [`LensWarp`] from `WarpRectilinear` (ID 1), `WarpFisheye` (ID 2) and
//!   `WarpRectilinear2` (ID 14) in OpcodeList3, distortion plus per-plane lateral chromatic
//!   aberration.
//!
//! Other opcodes are ignored, and so are opcodes whose DNG version is newer than 1.6.0.0
//! (the spec they are implemented from: a newer opcode version may change its parameters).
//! The opcode models are independent implementations of the DNG 1.6.0.0 specification,
//! chapter 7 ("Opcode List Processing").
//!
//! Assumptions:
//! - OpcodeList2 and OpcodeList3 act on the ActiveArea (the stage image the spec defines
//!   for both lists); the decoded frame is placed in it from the decoder's crop
//!   (`crate::raw`'s `stage_frame`).
//! - Warp planes 0, 1 and 2 are red, green and blue (the decoded RGB's order, as for every
//!   CFA camera DNG seen); a one-plane warp applies to all three.
//! - Opcodes are applied by the develop in its own order: FixVignetteRadial as part of the
//!   lens-shading gains on the raw mosaic, the warps in the develop's resample. A
//!   FixVignetteRadial listed after a warp in OpcodeList3 (on the corrected image) is
//!   therefore evaluated at the captured position instead, which differs by the warp's
//!   displacement of a smooth radial gain.
//!
//! Layout (the same in DNG 1.6 and 1.7, all big-endian): a list is a `u32` count, then per opcode its ID,
//! DNG version, flags and parameter byte count (`u32` each) and the parameters. GainMap
//! parameters are Top, Left, Bottom, Right, Plane, Planes, RowPitch, ColPitch, MapPointsV,
//! MapPointsH (`u32`), MapSpacingV, MapSpacingH, MapOriginV, MapOriginH (`f64`), MapPlanes
//! (`u32`) and `MapPointsV × MapPointsH × MapPlanes` `f32` gains (plane-interleaved).
//! Map positions are fractions of the opcode list's stage image, at pixel centres.

use crate::io::{GainGrid, GainMap, LensWarp};
use crate::raw::Orient;
use crate::tool::ProbeValue;

pub(crate) const GAIN_MAP_ID: u32 = 9;

/// One parsed `GainMap` opcode, in the coordinates of the stage image it applies to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpcodeGainMap {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
    pub plane: u32,
    pub planes: u32,
    pub row_pitch: u32,
    pub col_pitch: u32,
    pub points_v: u32,
    pub points_h: u32,
    pub spacing_v: f64,
    pub spacing_h: f64,
    pub origin_v: f64,
    pub origin_h: f64,
    pub map_planes: u32,
    pub gains: Vec<f32>,
}

impl OpcodeGainMap {
    /// The map's gain grid for `map_plane`, in the stage image's fractional coordinates.
    fn grid(&self, map_plane: u32) -> GainGrid {
        let np = self.map_planes as usize;
        let gains = self
            .gains
            .iter()
            .skip(map_plane as usize)
            .step_by(np)
            .copied()
            .collect();
        GainGrid {
            points: [self.points_h, self.points_v],
            origin: [self.origin_h as f32, self.origin_v as f32],
            spacing: [self.spacing_h as f32, self.spacing_v as f32],
            gains,
        }
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let b = self.buf.get(self.at..self.at.checked_add(N)?)?;
        self.at += N;
        b.try_into().ok()
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }
    fn f64(&mut self) -> Option<f64> {
        self.take().map(f64::from_be_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_be_bytes)
    }
}

/// One opcode of a list: its ID, flags and parameter bytes.
struct Op<'a> {
    id: u32,
    flags: u32,
    params: &'a [u8],
}

impl Op<'_> {
    /// Flag bit 0: the opcode is optional.
    fn optional(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// Newest opcode DNG version these parsers implement (1.6.0.0).
const MAX_OPCODE_VERSION: u32 = 0x0106_0000;

/// The opcodes of one list (skipping those newer than [`MAX_OPCODE_VERSION`]), up to the
/// first that cannot be located (the rest of the list
/// cannot be found after it).
fn ops(list: &[u8]) -> Vec<Op<'_>> {
    let mut out = Vec::new();
    let mut r = Reader { buf: list, at: 0 };
    let Some(count) = r.u32() else {
        return out;
    };
    for _ in 0..count {
        let (Some(id), Some(version), Some(flags), Some(size)) =
            (r.u32(), r.u32(), r.u32(), r.u32())
        else {
            break;
        };
        let Some(params) =
            r.at.checked_add(size as usize)
                .and_then(|end| list.get(r.at..end))
        else {
            break;
        };
        r.at += size as usize;
        if version > MAX_OPCODE_VERSION {
            continue;
        }
        out.push(Op { id, flags, params });
    }
    out
}

/// Every well-formed GainMap of one opcode list. Parsing stops at the first malformed
/// opcode (the rest of the list cannot be located), keeping the maps before it.
pub(crate) fn parse_gain_maps(list: &[u8]) -> Vec<OpcodeGainMap> {
    let mut out = Vec::new();
    for op in ops(list) {
        if op.id == GAIN_MAP_ID {
            match parse_gain_map(op.params) {
                Some(m) => out.push(m),
                None => break,
            }
        }
    }
    out
}

fn parse_gain_map(params: &[u8]) -> Option<OpcodeGainMap> {
    let mut r = Reader { buf: params, at: 0 };
    let mut m = OpcodeGainMap {
        top: r.u32()?,
        left: r.u32()?,
        bottom: r.u32()?,
        right: r.u32()?,
        plane: r.u32()?,
        planes: r.u32()?,
        row_pitch: r.u32()?,
        col_pitch: r.u32()?,
        points_v: r.u32()?,
        points_h: r.u32()?,
        spacing_v: r.f64()?,
        spacing_h: r.f64()?,
        origin_v: r.f64()?,
        origin_h: r.f64()?,
        map_planes: r.u32()?,
        gains: Vec::new(),
    };
    let n = (m.points_v as u64)
        .checked_mul(m.points_h as u64)
        .and_then(|n| n.checked_mul(m.map_planes as u64))?;
    let finite = |v: f64| v.is_finite() && (v as f32).is_finite();
    let valid = m.points_v >= 1
        && m.points_h >= 1
        && m.map_planes >= 1
        && m.planes >= 1
        && m.row_pitch >= 1
        && m.col_pitch >= 1
        && m.spacing_v > 0.0
        && m.spacing_h > 0.0
        && finite(m.spacing_v)
        && finite(m.spacing_h)
        && finite(m.origin_v)
        && finite(m.origin_h)
        && n.checked_mul(4) == Some((params.len() - r.at) as u64);
    if !valid {
        return None;
    }
    m.gains = (0..n).map(|_| r.f32()).collect::<Option<_>>()?;
    m.gains.iter().all(|g| g.is_finite()).then_some(m)
}

/// Which list a map came from: list 2 holds single-plane CFA data, list 3 runs after
/// demosaic, where planes are colours. (List 1 is not used, see `crate::raw`.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Cfa,
    Rgb,
}

/// Where the decoded frame sits in an opcode list's stage image.
pub(crate) struct Layout<'a> {
    /// Stage image size (the active area for lists 2 and 3).
    pub stage: [u32; 2],
    /// Top-left of the decoder's crop inside the stage image, and the crop's size.
    pub crop_origin: [u32; 2],
    pub crop: [u32; 2],
    /// Applied after cropping (the frame is `crop`, transposed if the orientation swaps axes).
    pub orientation: Orient,
    /// Colour (0 R, 1 G, 2 B) of the cropped, unoriented photosite `(x, y)`, and the
    /// period `[w, h]` its pattern repeats with.
    pub color: &'a dyn Fn(u32, u32) -> u8,
    pub cfa_period: [u32; 2],
}

/// Most pattern positions a [`GainMap`] from a file may have (an 8×8 CFA period).
pub(crate) const MAX_CELLS: u32 = 64;

/// Converts the GainMaps of one or more opcode lists into a frame-space [`GainMap`].
/// Maps that do not cover the whole stage image (apart from their pitch offset) or whose
/// pitch exceeds 8 are skipped: what is applied is then a subset, never a misplaced map.
/// Returns `None` when no usable map remains, or when the result would exceed
/// [`MAX_CELLS`] pattern positions or [`ProbeValue::MAX_DATA`] gains in total (crafted
/// files must not make the decoder allocate without bound).
pub(crate) fn to_gain_map(lists: &[(Stage, Layout, Vec<OpcodeGainMap>)]) -> Option<GainMap> {
    // Usable maps with their layout and stage.
    let maps: Vec<(Stage, &Layout, &OpcodeGainMap)> = lists
        .iter()
        .flat_map(|(stage, layout, maps)| maps.iter().map(move |m| (*stage, layout, m)))
        .filter(|(_, l, m)| {
            m.row_pitch <= 8
                && m.col_pitch <= 8
                && m.top < m.row_pitch
                && m.left < m.col_pitch
                && m.bottom >= l.stage[1]
                && m.right >= l.stage[0]
        })
        .collect();
    let first = maps.first()?;
    let swap = first.1.orientation.transposes();
    // Sensor-space period, then frame-space (transposed orientations swap the axes). Maps
    // of colour planes vary with the CFA, so the period also spans the CFA pattern.
    let pitch = |(stage, l, m): &(Stage, &Layout, &OpcodeGainMap)| match stage {
        Stage::Cfa => [m.col_pitch, m.row_pitch],
        Stage::Rgb => [
            lcm(m.col_pitch, l.cfa_period[0]),
            lcm(m.row_pitch, l.cfa_period[1]),
        ],
    };
    let pw = maps.iter().fold(1, |p, m| lcm(p, pitch(m)[0]));
    let ph = maps.iter().fold(1, |p, m| lcm(p, pitch(m)[1]));
    let period = if swap { [ph, pw] } else { [pw, ph] };
    if pw * ph > MAX_CELLS {
        return None;
    }
    // Every cell holds at most the largest map's points (products are sampled on the
    // first map's layout).
    let largest = maps
        .iter()
        .map(|(_, _, m)| m.points_h as u64 * m.points_v as u64)
        .max()?;
    if largest * (pw * ph) as u64 > ProbeValue::MAX_DATA as u64 {
        return None;
    }
    // Each map's planes in frame space, built once and shared by the cells using them.
    let planes: Vec<Vec<GainGrid>> = maps
        .iter()
        .map(|(stage, l, m)| {
            let n = match stage {
                Stage::Cfa => 1,
                Stage::Rgb => m.map_planes,
            };
            (0..n).map(|p| to_frame(&m.grid(p), l)).collect()
        })
        .collect();
    let frame = |l: &Layout| {
        if swap { [l.crop[1], l.crop[0]] } else { l.crop }
    };
    let mut grids = Vec::with_capacity((period[0] * period[1]) as usize);
    for oy in 0..period[1] {
        for ox in 0..period[0] {
            let mut cell: Option<GainGrid> = None;
            for (mi, &(stage, l, m)) in maps.iter().enumerate() {
                let [fw, fh] = frame(l);
                // A representative photosite of this pattern position, in crop coordinates.
                let (cx, cy) = l.orientation.map(
                    ox.min(fw - 1) as usize,
                    oy.min(fh - 1) as usize,
                    l.crop[0] as usize,
                    l.crop[1] as usize,
                );
                let (sx, sy) = (cx as u32 + l.crop_origin[0], cy as u32 + l.crop_origin[1]);
                // `left < col_pitch` and `top < row_pitch` (checked above).
                if (sx + m.col_pitch - m.left) % m.col_pitch != 0
                    || (sy + m.row_pitch - m.top) % m.row_pitch != 0
                {
                    continue;
                }
                let map_plane = match stage {
                    Stage::Cfa if m.plane == 0 => 0,
                    Stage::Cfa => continue,
                    Stage::Rgb => {
                        let c = (l.color)(cx as u32, cy as u32) as u32;
                        if c < m.plane || c >= m.plane + m.planes {
                            continue;
                        }
                        (c - m.plane).min(m.map_planes - 1)
                    }
                };
                let grid = &planes[mi][map_plane as usize];
                cell = Some(match cell {
                    None => grid.clone(),
                    Some(prev) => multiply(prev, grid),
                });
            }
            grids.push(cell.unwrap_or_else(|| GainGrid {
                points: [1, 1],
                origin: [0.5, 0.5],
                spacing: [1.0, 1.0],
                gains: vec![1.0],
            }));
        }
    }
    Some(GainMap { period, grids })
}

/// `g` (stage fractions) in the oriented frame's fractions.
fn to_frame(g: &GainGrid, l: &Layout) -> GainGrid {
    // Stage → crop: u_c = (u_s · stage − crop_origin) / crop (pixel-centre fractions).
    let axis = |i: usize| {
        let k = l.stage[i] as f32 / l.crop[i] as f32;
        (
            g.origin[i] * k - l.crop_origin[i] as f32 / l.crop[i] as f32,
            g.spacing[i] * k,
        )
    };
    let crop_axes = [axis(0), axis(1)];
    let (swap, flip_x, flip_y) = l.orientation.fractional();
    let flips = [flip_x, flip_y];
    // Frame axis `a` reads crop axis `src[a]`.
    let src = if swap { [1, 0] } else { [0, 1] };
    let n = g.points.map(|p| p as usize);
    let mut origin = [0.0; 2];
    let mut spacing = [0.0; 2];
    let mut points = [0; 2];
    for a in 0..2 {
        let c = src[a];
        let (o, s) = crop_axes[c];
        points[a] = g.points[c];
        spacing[a] = s;
        origin[a] = if flips[c] {
            1.0 - (o + s * (n[c] - 1) as f32)
        } else {
            o
        };
    }
    let mut gains = Vec::with_capacity(g.gains.len());
    for b in 0..points[1] as usize {
        for a in 0..points[0] as usize {
            let mut idx = [0usize; 2];
            idx[src[0]] = a;
            idx[src[1]] = b;
            for c in 0..2 {
                if flips[c] {
                    idx[c] = n[c] - 1 - idx[c];
                }
            }
            gains.push(g.gains[idx[1] * n[0] + idx[0]]);
        }
    }
    GainGrid {
        points,
        origin,
        spacing,
        gains,
    }
}

/// `a` times `b`, sampled on `a`'s points (exact when both share a layout).
fn multiply(mut a: GainGrid, b: &GainGrid) -> GainGrid {
    let nx = a.points[0] as usize;
    for (i, g) in a.gains.iter_mut().enumerate() {
        let (x, y) = ((i % nx) as f32, (i / nx) as f32);
        *g *= b.gain_at(
            a.origin[0] + a.spacing[0] * x,
            a.origin[1] + a.spacing[1] * y,
        );
    }
    a
}

fn lcm(a: u32, b: u32) -> u32 {
    crate::raw::lcm(a, b)
}

// ── lens warps and radial vignetting ─────────────────────────────────────────

pub(crate) const WARP_RECTILINEAR_ID: u32 = 1;
pub(crate) const WARP_FISHEYE_ID: u32 = 2;
pub(crate) const FIX_VIGNETTE_RADIAL_ID: u32 = 3;
pub(crate) const WARP_RECTILINEAR2_ID: u32 = 14;

/// One plane's radial model of a warp opcode: the factor `f(r)` such that the plane's
/// captured position is `c + m · f(r) · Δ` for a corrected position at normalised offset `Δ`
/// (`|Δ| = r`, 1 at the stage image's farthest pixel).
#[derive(Clone, Debug, PartialEq)]
enum Radial {
    /// `f = Σ k[p] r^p` at `r` clamped to `clamp`, or its reciprocal (WarpRectilinear,
    /// WarpRectilinear2).
    Poly {
        k: Vec<f64>,
        clamp: [f64; 2],
        reciprocal: bool,
    },
    /// `f = (k0 θ + k1 θ³ + k2 θ⁵ + k3 θ⁷) / r`, `θ = atan r` (WarpFisheye).
    Fisheye([f64; 4]),
}

impl Radial {
    fn factor(&self, r: f64) -> f64 {
        match self {
            Radial::Poly {
                k,
                clamp,
                reciprocal,
            } => {
                let x = r.clamp(clamp[0], clamp[1]);
                let f = k.iter().rev().fold(0.0, |acc, c| acc * x + c);
                if *reciprocal { 1.0 / f } else { f }
            }
            Radial::Fisheye(k) => {
                if r < 1e-9 {
                    return k[0];
                }
                let t = r.atan();
                let t2 = t * t;
                t * (k[0] + t2 * (k[1] + t2 * (k[2] + t2 * k[3]))) / r
            }
        }
    }
}

/// A parsed warp opcode, in its stage image's normalised terms.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpcodeWarp {
    /// One model per plane, or one for every plane.
    planes: Vec<Radial>,
    /// Largest tangential coefficient magnitude (`kt0`, `kt1`) over the planes.
    tangential: f64,
    /// Normalised optical centre `(ĉx, ĉy)`.
    centre: [f64; 2],
}

/// The warp opcodes of OpcodeList3 that apply, in order: WarpRectilinear, WarpFisheye and
/// WarpRectilinear2, honouring the spec's skip rule (an optional WarpRectilinear2 replaces
/// a WarpRectilinear or WarpFisheye right after it). A malformed warp is left out.
pub(crate) fn parse_warps(list: &[u8]) -> Vec<OpcodeWarp> {
    let mut out = Vec::new();
    let mut skip_next = false;
    for op in ops(list) {
        let skip = std::mem::take(&mut skip_next);
        let warp = match op.id {
            WARP_RECTILINEAR_ID | WARP_FISHEYE_ID if skip => continue,
            WARP_RECTILINEAR_ID => parse_rectilinear(op.params),
            WARP_FISHEYE_ID => parse_fisheye(op.params),
            WARP_RECTILINEAR2_ID => {
                // The spec's rule: a reader that applies an optional WarpRectilinear2 skips
                // the legacy warp written after it for older readers. One it cannot parse
                // is not applied, so the legacy warp then is.
                let w = parse_rectilinear2(op.params);
                skip_next = op.optional() && w.is_some();
                w
            }
            _ => continue,
        };
        out.extend(warp);
    }
    out
}

/// `N` (1 to 4 planes) and then `N` coefficient sets of `per` doubles, the centre and
/// `tail` more bytes; `None` unless the byte count is exactly that.
fn warp_sets(params: &[u8], per: usize, tail: usize) -> Option<(Reader<'_>, usize)> {
    let mut r = Reader { buf: params, at: 0 };
    let n = r.u32()? as usize;
    if !(1..=4).contains(&n) || params.len() != 4 + n * per * 8 + 16 + tail {
        return None;
    }
    Some((r, n))
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn parse_rectilinear(params: &[u8]) -> Option<OpcodeWarp> {
    let (mut r, n) = warp_sets(params, 6, 0)?;
    let mut planes = Vec::with_capacity(n);
    let mut tangential = 0.0f64;
    for _ in 0..n {
        let c: Vec<f64> = (0..6).map(|_| r.f64()).collect::<Option<_>>()?;
        if !finite(&c) {
            return None;
        }
        planes.push(Radial::Poly {
            k: vec![c[0], 0.0, c[1], 0.0, c[2], 0.0, c[3]],
            clamp: [0.0, f64::INFINITY],
            reciprocal: false,
        });
        tangential = tangential.max(c[4].abs()).max(c[5].abs());
    }
    let centre = [r.f64()?, r.f64()?];
    finite(&centre).then_some(OpcodeWarp {
        planes,
        tangential,
        centre,
    })
}

fn parse_fisheye(params: &[u8]) -> Option<OpcodeWarp> {
    let (mut r, n) = warp_sets(params, 4, 0)?;
    let mut planes = Vec::with_capacity(n);
    for _ in 0..n {
        let k = [r.f64()?, r.f64()?, r.f64()?, r.f64()?];
        if !finite(&k) {
            return None;
        }
        planes.push(Radial::Fisheye(k));
    }
    let centre = [r.f64()?, r.f64()?];
    finite(&centre).then_some(OpcodeWarp {
        planes,
        tangential: 0.0,
        centre,
    })
}

fn parse_rectilinear2(params: &[u8]) -> Option<OpcodeWarp> {
    // Per set: kr0..kr14, kt0, kt1, min and max valid radius; then the centre and
    // `reciprocalRadial` (a LONG).
    let (mut r, n) = warp_sets(params, 19, 4)?;
    let mut sets = Vec::with_capacity(n);
    let mut tangential = 0.0f64;
    for _ in 0..n {
        let c: Vec<f64> = (0..19).map(|_| r.f64()).collect::<Option<_>>()?;
        let (min, max) = (c[17], c[18]);
        if !finite(&c) || !(0.0 <= min && min < max && max <= 1.0) {
            return None;
        }
        tangential = tangential.max(c[15].abs()).max(c[16].abs());
        sets.push((c[..15].to_vec(), [min, max]));
    }
    let centre = [r.f64()?, r.f64()?];
    let reciprocal = r.u32()? != 0;
    let planes = sets
        .into_iter()
        .map(|(k, clamp)| Radial::Poly {
            k,
            clamp,
            reciprocal,
        })
        .collect();
    finite(&centre).then_some(OpcodeWarp {
        planes,
        tangential,
        centre,
    })
}

/// Where the decoded frame sits in an opcode list's stage image, and how it is oriented
/// (the parts of [`Layout`] a radial model needs).
#[derive(Clone, Copy, Debug)]
pub(crate) struct StageFrame {
    pub stage: [u32; 2],
    pub crop_origin: [u32; 2],
    pub crop: [u32; 2],
    pub orientation: Orient,
}

impl StageFrame {
    /// The stage's optical centre `(ĉx, ĉy)` in pixel coordinates (pixel centres at
    /// integers, as the spec measures), and `m`, its distance to the farthest pixel.
    fn centre(&self, c: [f64; 2]) -> ([f64; 2], f64) {
        let last = [self.stage[0] as f64 - 1.0, self.stage[1] as f64 - 1.0];
        let p = [c[0] * last[0], c[1] * last[1]];
        let mx = p[0].abs().max((last[0] - p[0]).abs());
        let my = p[1].abs().max((last[1] - p[1]).abs());
        (p, (mx * mx + my * my).sqrt())
    }

    /// Stage pixel position `p` (pixel coordinates) as fractions of the oriented frame.
    fn frame_fraction(&self, p: [f64; 2]) -> [f32; 2] {
        let crop = [
            (p[0] + 0.5 - self.crop_origin[0] as f64) / self.crop[0] as f64,
            (p[1] + 0.5 - self.crop_origin[1] as f64) / self.crop[1] as f64,
        ];
        let (swap, flip_x, flip_y) = self.orientation.fractional();
        let a = if flip_x { 1.0 - crop[0] } else { crop[0] };
        let b = if flip_y { 1.0 - crop[1] } else { crop[1] };
        let (u, v) = if swap { (b, a) } else { (a, b) };
        [u as f32, v as f32]
    }

    /// Stage pixel coordinates of the oriented frame's fraction `(u, v)` (the inverse of
    /// [`Self::frame_fraction`]).
    fn stage_pos(&self, u: f64, v: f64) -> [f64; 2] {
        let (swap, flip_x, flip_y) = self.orientation.fractional();
        let (a, b) = if swap { (v, u) } else { (u, v) };
        let p = if flip_x { 1.0 - a } else { a };
        let q = if flip_y { 1.0 - b } else { b };
        [
            self.crop_origin[0] as f64 + p * self.crop[0] as f64 - 0.5,
            self.crop_origin[1] as f64 + q * self.crop[1] as f64 - 0.5,
        ]
    }

    /// Distance from stage position `c` to the farthest corner of the decoded frame.
    fn frame_radius(&self, c: [f64; 2]) -> f64 {
        let x0 = self.crop_origin[0] as f64 - 0.5;
        let y0 = self.crop_origin[1] as f64 - 0.5;
        let (x1, y1) = (x0 + self.crop[0] as f64, y0 + self.crop[1] as f64);
        let mx = (c[0] - x0).abs().max((x1 - c[0]).abs());
        let my = (c[1] - y0).abs().max((y1 - c[1]).abs());
        (mx * mx + my * my).sqrt()
    }

    fn valid(&self) -> bool {
        self.crop[0] >= 2
            && self.crop[1] >= 2
            && self.crop_origin[0] as u64 + self.crop[0] as u64 <= self.stage[0] as u64
            && self.crop_origin[1] as u64 + self.crop[1] as u64 <= self.stage[1] as u64
    }
}

/// Most a dropped tangential term may move a pixel, in stage px: the radial model ignores
/// `kt0`/`kt1`, so warps whose tangential part is larger are not applied at all. The
/// tangential displacement is `m · (kt0 · 2ΔxΔy + kt1 · (r² + 2Δx²))` (and its mirror in y)
/// with `|Δx|, |Δy| ≤ r ≤ 1`, so at most `m · (|kt0| + 3|kt1|) ≤ 4 · m · max |kt|`: that
/// bound is what is compared.
const MAX_TANGENTIAL_PX: f64 = 0.5;

/// The warp opcodes of OpcodeList3, applied in order, as one [`LensWarp`] over the decoded
/// frame. `None` when there is none, or it cannot be expressed: planes other than 1 or 3,
/// different optical centres, a tangential part over [`MAX_TANGENTIAL_PX`], or a result
/// `crate::warp::from_fn` rejects.
pub(crate) fn to_lens_warp(warps: &[OpcodeWarp], f: &StageFrame) -> Option<LensWarp> {
    let m = opcode_model(warps, f)?;
    crate::warp::fill_frame(m.centre, m.size, m.ratio)
}

/// The warps' combined model over the decoded frame before it is normalised to fill it.
struct OpcodeModel<F> {
    /// Optical centre, in frame fractions.
    centre: [f32; 2],
    /// The oriented frame size.
    size: [f64; 2],
    /// Each plane's ratio at a corrected radius (1 = the frame's farthest corner).
    ratio: F,
}

/// The warps' [`OpcodeModel`]. `None` as for [`to_lens_warp`].
fn opcode_model<'a>(
    warps: &'a [OpcodeWarp],
    f: &StageFrame,
) -> Option<OpcodeModel<impl Fn(usize, f64) -> f64 + 'a>> {
    let first = warps.first()?;
    if !f.valid()
        || warps.iter().any(|w| {
            !matches!(w.planes.len(), 1 | 3)
                || (w.centre[0] - first.centre[0]).abs() > 1e-9
                || (w.centre[1] - first.centre[1]).abs() > 1e-9
        })
    {
        return None;
    }
    let (c, m) = f.centre(first.centre);
    if m <= 0.0
        || warps
            .iter()
            .any(|w| 4.0 * m * w.tangential > MAX_TANGENTIAL_PX)
    {
        return None;
    }
    // Our radius 1 is the decoded frame's farthest corner; the spec's is the stage's.
    let to_stage = f.frame_radius(c) / m;
    let (swap, _, _) = f.orientation.fractional();
    let [cw, ch] = f.crop.map(|v| v as f64);
    let size = if swap { [ch, cw] } else { [cw, ch] };
    let ratio = move |plane: usize, r: f64| {
        // Output → input: the last opcode maps first.
        let mut x = r * to_stage;
        let mut total = 1.0;
        for w in warps.iter().rev() {
            let k = w.planes[plane.min(w.planes.len() - 1)].factor(x);
            total *= k;
            x *= k;
        }
        total
    };
    Some(OpcodeModel {
        centre: f.frame_fraction(c),
        size,
        ratio,
    })
}

/// FixVignetteRadial's parameters: `k0..k4` and the normalised centre.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpcodeVignette {
    k: [f64; 5],
    centre: [f64; 2],
}

/// Every well-formed FixVignetteRadial of one opcode list.
pub(crate) fn parse_vignettes(list: &[u8]) -> Vec<OpcodeVignette> {
    ops(list)
        .into_iter()
        .filter(|op| op.id == FIX_VIGNETTE_RADIAL_ID && op.params.len() == 7 * 8)
        .filter_map(|op| {
            let mut r = Reader {
                buf: op.params,
                at: 0,
            };
            let v: Vec<f64> = (0..7).map(|_| r.f64()).collect::<Option<_>>()?;
            finite(&v).then(|| OpcodeVignette {
                k: [v[0], v[1], v[2], v[3], v[4]],
                centre: [v[5], v[6]],
            })
        })
        .collect()
}

/// Gains a FixVignetteRadial may have: the vignette tool's own range
/// (`prism_tools::vignette_correction::GAIN_RANGE`), which rejects a map outside it anyway.
const RADIAL_GAIN_RANGE: [f64; 2] = [0.25, 8.0];

/// Side of the grid a FixVignetteRadial is sampled into (its gain is a smooth polynomial).
const VIGNETTE_GRID: u32 = 33;

/// The gains of `vignettes` (each with the stage frame of its list), multiplied, as one grid
/// over the decoded frame (`g = 1 + k0 r² + k1 r⁴ + k2 r⁶ + k3 r⁸ + k4 r¹⁰`, `r` normalised to
/// the stage's farthest pixel). `None` when there are none, a gain is outside
/// [`RADIAL_GAIN_RANGE`] (or not finite), or every gain is within 0.1 % of 1 (neutral).
pub(crate) fn vignette_grid(vignettes: &[(OpcodeVignette, StageFrame)]) -> Option<GainGrid> {
    if vignettes.is_empty() || vignettes.iter().any(|(_, f)| !f.valid()) {
        return None;
    }
    let n = VIGNETTE_GRID;
    let mut gains = Vec::with_capacity((n * n) as usize);
    for j in 0..n {
        for i in 0..n {
            let (u, v) = (i as f64 / (n - 1) as f64, j as f64 / (n - 1) as f64);
            let mut g = 1.0f64;
            for (op, f) in vignettes {
                let (c, m) = f.centre(op.centre);
                let p = f.stage_pos(u, v);
                let r2 = ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2)) / (m * m).max(1e-12);
                g *= 1.0 + op.k.iter().rev().fold(0.0, |acc, k| (acc + k) * r2);
            }
            if !(RADIAL_GAIN_RANGE[0]..=RADIAL_GAIN_RANGE[1]).contains(&g) {
                return None;
            }
            gains.push(g as f32);
        }
    }
    if gains.iter().all(|g| (g - 1.0).abs() < 1e-3) {
        return None;
    }
    Some(GainGrid {
        points: [n, n],
        origin: [0.0, 0.0],
        spacing: [1.0 / (n - 1) as f32; 2],
        gains,
    })
}

/// `map` with every grid also multiplied by `radial` (a period-1 grid over the frame), or
/// `radial` alone. Each product is sampled on the denser of the two grids while all of
/// them together stay within [`ProbeValue::MAX_DATA`] gains; past that, on the map's own
/// grids (already within it).
pub(crate) fn with_radial(map: Option<GainMap>, radial: GainGrid) -> GainMap {
    match map {
        None => GainMap {
            period: [1, 1],
            grids: vec![radial],
        },
        Some(mut m) => {
            let dense = |a: &GainGrid| a.points[0] as u64 * a.points[1] as u64;
            let on_denser: u64 = m.grids.iter().map(|g| dense(g).max(dense(&radial))).sum();
            let may_grow = on_denser <= ProbeValue::MAX_DATA as u64;
            for g in &mut m.grids {
                *g = if !may_grow || dense(g) >= dense(&radial) {
                    multiply(g.clone(), &radial)
                } else {
                    multiply(radial.clone(), g)
                };
            }
            m
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::Size;

    /// A GainMap opcode's bytes (parameters only).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn gain_map_params(
        area: [u32; 4],
        plane: [u32; 2],
        pitch: [u32; 2],
        points: [u32; 2],
        spacing: [f64; 2],
        origin: [f64; 2],
        map_planes: u32,
        gains: &[f32],
    ) -> Vec<u8> {
        let mut b = Vec::new();
        for v in area.iter().chain(&plane).chain(&pitch).chain(&points) {
            b.extend(v.to_be_bytes());
        }
        for v in spacing.iter().chain(&origin) {
            b.extend(v.to_be_bytes());
        }
        b.extend(map_planes.to_be_bytes());
        for g in gains {
            b.extend(g.to_be_bytes());
        }
        b
    }

    /// An opcode list of `(id, params)`.
    pub(crate) fn opcode_list(ops: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = (ops.len() as u32).to_be_bytes().to_vec();
        for (id, p) in ops {
            b.extend(id.to_be_bytes());
            b.extend([1u8, 3, 0, 0]); // DNG version 1.3.0.0
            b.extend(1u32.to_be_bytes()); // optional
            b.extend((p.len() as u32).to_be_bytes());
            b.extend(p);
        }
        b
    }

    fn bayer_maps(w: u32, h: u32) -> Vec<u8> {
        // Four 3×2 maps, one per Bayer site; site (x, y) has gains `10·site + index`.
        let ops: Vec<(u32, Vec<u8>)> = (0..4u32)
            .map(|site| {
                let gains: Vec<f32> = (0..6).map(|i| (10 * site + i) as f32).collect();
                (
                    GAIN_MAP_ID,
                    gain_map_params(
                        [site / 2, site % 2, h, w],
                        [0, 1],
                        [2, 2],
                        [2, 3],
                        [1.0, 0.5],
                        [0.0, 0.0],
                        1,
                        &gains,
                    ),
                )
            })
            .collect();
        // A WarpRectilinear (ID 1) between them must be skipped.
        let mut with_other = ops[..2].to_vec();
        with_other.push((1, vec![0u8; 12]));
        with_other.extend_from_slice(&ops[2..]);
        opcode_list(&with_other)
    }

    #[test]
    fn parses_gain_maps_and_skips_other_opcodes() {
        let maps = parse_gain_maps(&bayer_maps(40, 30));
        assert_eq!(maps.len(), 4);
        let m = &maps[3];
        assert_eq!((m.top, m.left, m.bottom, m.right), (1, 1, 30, 40));
        assert_eq!((m.row_pitch, m.col_pitch), (2, 2));
        assert_eq!((m.points_v, m.points_h, m.map_planes), (2, 3, 1));
        assert_eq!((m.spacing_v, m.spacing_h), (1.0, 0.5));
        assert_eq!(m.gains, vec![30.0, 31.0, 32.0, 33.0, 34.0, 35.0]);
    }

    #[test]
    fn malformed_lists_keep_what_parsed() {
        let full = bayer_maps(40, 30);
        // Truncated inside the last map: the first three survive.
        assert_eq!(parse_gain_maps(&full[..full.len() - 3]).len(), 3);
        assert!(parse_gain_maps(&[]).is_empty());
        assert!(parse_gain_maps(&[0, 0, 0]).is_empty());
        // A gain count that disagrees with the declared grid is rejected.
        let bad = gain_map_params(
            [0, 0, 10, 10],
            [0, 1],
            [1, 1],
            [2, 2],
            [1.0, 1.0],
            [0.0, 0.0],
            1,
            &[1.0, 1.0, 1.0],
        );
        assert!(parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, bad)])).is_empty());
        // Non-positive spacing is rejected.
        let bad = gain_map_params(
            [0, 0, 10, 10],
            [0, 1],
            [1, 1],
            [1, 1],
            [0.0, 1.0],
            [0.0, 0.0],
            1,
            &[1.0],
        );
        assert!(parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, bad)])).is_empty());
    }

    /// The bilinear gain of an opcode map at stage pixel `(x, y)`, straight from its fields.
    fn stage_gain(m: &OpcodeGainMap, plane: u32, stage: [u32; 2], x: u32, y: u32) -> f32 {
        m.grid(plane).gain_at(
            (x as f32 + 0.5) / stage[0] as f32,
            (y as f32 + 0.5) / stage[1] as f32,
        )
    }

    /// Every orientation and an odd crop offset: the frame-space map's gain at each oriented
    /// pixel equals the stage map's gain at the photosite it came from.
    #[test]
    fn frame_gain_matches_the_stage_map_for_every_orientation() {
        let stage = [40u32, 30];
        let maps = parse_gain_maps(&bayer_maps(stage[0], stage[1]));
        let (cw, ch) = (33u32, 21u32);
        let crop_origin = [3u32, 5];
        let color = |_: u32, _: u32| 0u8;
        for o in [
            Orient::Normal,
            Orient::HorizontalFlip,
            Orient::Rotate180,
            Orient::VerticalFlip,
            Orient::Transpose,
            Orient::Rotate90,
            Orient::Transverse,
            Orient::Rotate270,
        ] {
            let layout = Layout {
                stage,
                crop_origin,
                crop: [cw, ch],
                orientation: o,
                color: &color,
                cfa_period: [2, 2],
            };
            let gm = to_gain_map(&[(Stage::Cfa, layout, maps.clone())]).unwrap();
            assert_eq!(gm.period, [2, 2]);
            let size = if o.transposes() {
                Size::new(ch, cw)
            } else {
                Size::new(cw, ch)
            };
            for y in 0..size.h {
                for x in 0..size.w {
                    let (cx, cy) = o.map(x as usize, y as usize, cw as usize, ch as usize);
                    let (sx, sy) = (cx as u32 + crop_origin[0], cy as u32 + crop_origin[1]);
                    let m = maps
                        .iter()
                        .find(|m| (sx - m.left) % 2 == 0 && (sy - m.top) % 2 == 0)
                        .unwrap();
                    let want = stage_gain(m, 0, stage, sx, sy);
                    let got = gm.gain_at(x, y, size);
                    assert!(
                        (got - want).abs() < 1e-3,
                        "{o:?} ({x},{y}) from ({sx},{sy}): {got} vs {want}"
                    );
                }
            }
        }
    }

    #[test]
    fn rgb_stage_maps_pick_the_plane_of_each_photosite_color() {
        // One 2×2 map with 3 planes (R gains 2, G gains 3, B gains 4), list 3 semantics.
        let mut gains = Vec::new();
        for _ in 0..4 {
            gains.extend([2.0f32, 3.0, 4.0]);
        }
        let p = gain_map_params(
            [0, 0, 4, 4],
            [0, 3],
            [1, 1],
            [2, 2],
            [1.0, 1.0],
            [0.0, 0.0],
            3,
            &gains,
        );
        let maps = parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, p)]));
        let rggb = |x: u32, y: u32| [[0u8, 1], [1, 2]][(y % 2) as usize][(x % 2) as usize];
        let layout = Layout {
            stage: [4, 4],
            crop_origin: [0, 0],
            crop: [4, 4],
            orientation: Orient::Normal,
            color: &rggb,
            cfa_period: [2, 2],
        };
        let gm = to_gain_map(&[(Stage::Rgb, layout, maps)]).unwrap();
        // Pitch 1, but per-colour planes repeat with the CFA.
        assert_eq!(gm.period, [2, 2]);
        let size = Size::new(4, 4);
        assert_eq!(gm.gain_at(0, 0, size), 2.0);
        assert_eq!(gm.gain_at(1, 0, size), 3.0);
        assert_eq!(gm.gain_at(0, 1, size), 3.0);
        assert_eq!(gm.gain_at(3, 3, size), 4.0);
    }

    #[test]
    fn partial_maps_and_wrong_planes_are_skipped() {
        // Covers only the top half: skipped, so nothing usable remains.
        let p = gain_map_params(
            [0, 0, 5, 10],
            [0, 1],
            [1, 1],
            [1, 1],
            [1.0, 1.0],
            [0.0, 0.0],
            1,
            &[2.0],
        );
        let maps = parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, p)]));
        let color = |_: u32, _: u32| 0u8;
        let layout = Layout {
            stage: [10, 10],
            crop_origin: [0, 0],
            crop: [10, 10],
            orientation: Orient::Normal,
            color: &color,
            cfa_period: [2, 2],
        };
        assert!(to_gain_map(&[(Stage::Cfa, layout, maps)]).is_none());
    }

    /// Pitches 3, 5, 7 and 8 have a period of 840 per axis, and a 100×100 map on top of
    /// them would need hundreds of millions of gains: rejected before anything is built.
    #[test]
    fn crafted_maps_with_huge_periods_are_rejected_quickly() {
        let mut ops = Vec::new();
        for pitch in [3u32, 5, 7, 8] {
            ops.push((
                GAIN_MAP_ID,
                gain_map_params(
                    [0, 0, 64, 64],
                    [0, 1],
                    [pitch, pitch],
                    [1, 1],
                    [1.0, 1.0],
                    [0.0, 0.0],
                    1,
                    &[1.0],
                ),
            ));
        }
        let big: Vec<f32> = vec![1.0; 100 * 100];
        ops.push((
            GAIN_MAP_ID,
            gain_map_params(
                [0, 0, 64, 64],
                [0, 1],
                [1, 1],
                [100, 100],
                [0.01, 0.01],
                [0.0, 0.0],
                1,
                &big,
            ),
        ));
        let maps = parse_gain_maps(&opcode_list(&ops));
        assert_eq!(maps.len(), 5);
        let color = |_: u32, _: u32| 0u8;
        let layout = Layout {
            stage: [64, 64],
            crop_origin: [0, 0],
            crop: [64, 64],
            orientation: Orient::Normal,
            color: &color,
            cfa_period: [2, 2],
        };
        let start = std::time::Instant::now();
        assert!(to_gain_map(&[(Stage::Cfa, layout, maps.clone())]).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        // The 100×100 map alone is fine; with an 8×8 period it would exceed the data cap.
        let layout = Layout {
            stage: [64, 64],
            crop_origin: [0, 0],
            crop: [64, 64],
            orientation: Orient::Normal,
            color: &color,
            cfa_period: [2, 2],
        };
        assert!(to_gain_map(&[(Stage::Cfa, layout, vec![maps[4].clone()])]).is_some());
        let layout = Layout {
            stage: [64, 64],
            crop_origin: [0, 0],
            crop: [64, 64],
            orientation: Orient::Normal,
            color: &color,
            cfa_period: [2, 2],
        };
        let with_8 = vec![maps[3].clone(), maps[4].clone()];
        assert!(to_gain_map(&[(Stage::Cfa, layout, with_8)]).is_none());
    }

    /// WarpRectilinear parameters: per plane `[kr0, kr1, kr2, kr3, kt0, kt1]`, then the centre.
    pub(crate) fn rectilinear_params(sets: &[[f64; 6]], centre: [f64; 2]) -> Vec<u8> {
        let mut b = (sets.len() as u32).to_be_bytes().to_vec();
        for v in sets.iter().flatten().chain(&centre) {
            b.extend(v.to_be_bytes());
        }
        b
    }

    /// An opcode list whose opcodes carry `flags` (bit 0: optional).
    fn list_with_flags(ops: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = (ops.len() as u32).to_be_bytes().to_vec();
        for (id, flags, p) in ops {
            b.extend(id.to_be_bytes());
            b.extend([1u8, 6, 0, 0]);
            b.extend(flags.to_be_bytes());
            b.extend((p.len() as u32).to_be_bytes());
            b.extend(p);
        }
        b
    }

    /// The spec's WarpRectilinear mapping (radial part) of stage pixel `(x, y)`, in pixel
    /// coordinates, straight from the formulas.
    fn spec_rectilinear(k: [f64; 4], c: [f64; 2], stage: [u32; 2], x: f64, y: f64) -> [f64; 2] {
        let (x1, y1) = (stage[0] as f64 - 1.0, stage[1] as f64 - 1.0);
        let (cx, cy) = (c[0] * x1, c[1] * y1);
        let mx = cx.abs().max((x1 - cx).abs());
        let my = cy.abs().max((y1 - cy).abs());
        let m = (mx * mx + my * my).sqrt();
        let (dx, dy) = ((x - cx) / m, (y - cy) / m);
        let r2 = dx * dx + dy * dy;
        let f = k[0] + k[1] * r2 + k[2] * r2 * r2 + k[3] * r2 * r2 * r2;
        [cx + m * f * dx, cy + m * f * dy]
    }

    const ORIENTS: [Orient; 8] = [
        Orient::Normal,
        Orient::HorizontalFlip,
        Orient::Rotate180,
        Orient::VerticalFlip,
        Orient::Transpose,
        Orient::Rotate90,
        Orient::Transverse,
        Orient::Rotate270,
    ];

    /// Every orientation and an off-centre crop: the warp maps each oriented frame pixel's
    /// planes to where the spec puts them in the stage image.
    #[test]
    fn rectilinear_warps_match_the_spec_for_every_orientation() {
        let stage = [400u32, 300];
        let centre = [0.46, 0.53];
        let sets = [
            [0.98, 0.03, -0.01, 0.002, 0.0, 0.0],
            [0.97, 0.03, -0.01, 0.002, 0.0, 0.0],
            [0.96, 0.03, -0.01, 0.002, 0.0, 0.0],
        ];
        let list = opcode_list(&[(WARP_RECTILINEAR_ID, rectilinear_params(&sets, centre))]);
        let warps = parse_warps(&list);
        assert_eq!(warps.len(), 1);
        let (cw, ch) = (360u32, 250u32);
        for o in ORIENTS {
            let f = StageFrame {
                stage,
                crop_origin: [17, 21],
                crop: [cw, ch],
                orientation: o,
            };
            let w = unnormalised(&warps, &f);
            assert_fills_frame(&to_lens_warp(&warps, &f).unwrap(), &w);
            let size = if o.transposes() { [ch, cw] } else { [cw, ch] };
            let fs = [size[0] as f32, size[1] as f32];
            for (x, y) in [
                (0, 0),
                (size[0] - 1, 3),
                (size[0] / 2, size[1] - 1),
                (40, 90),
            ] {
                // The stage pixel this oriented frame pixel came from.
                let (cx, cy) = o.map(x as usize, y as usize, cw as usize, ch as usize);
                let (sx, sy) = (cx as f64 + 17.0, cy as f64 + 21.0);
                let p = f.stage_pos(
                    (x as f64 + 0.5) / size[0] as f64,
                    (y as f64 + 0.5) / size[1] as f64,
                );
                assert!(
                    (p[0] - sx).abs() < 1e-6 && (p[1] - sy).abs() < 1e-6,
                    "{o:?}"
                );
                for (plane, set) in sets.iter().enumerate() {
                    let k = [set[0], set[1], set[2], set[3]];
                    let want = spec_rectilinear(k, centre, stage, sx, sy);
                    let q = w.source(plane, fs, [x as f32 + 0.5, y as f32 + 0.5]);
                    let got = f.stage_pos((q[0] / fs[0]) as f64, (q[1] / fs[1]) as f64);
                    let err = (got[0] - want[0]).hypot(got[1] - want[1]);
                    assert!(
                        err < 0.05,
                        "{o:?} ({x},{y}) plane {plane}: {got:?} vs {want:?}"
                    );
                }
            }
        }
    }

    /// The opcodes' warp before it is normalised to fill the frame (what the spec maps).
    fn unnormalised(warps: &[OpcodeWarp], f: &StageFrame) -> LensWarp {
        let m = opcode_model(warps, f).unwrap();
        crate::warp::from_fn(m.centre, |p, r| (m.ratio)(p, r as f64)).unwrap()
    }

    /// `w` is `raw` divided by one factor, the largest ratio on the frame edge, so `w`'s
    /// edge just reaches the captured frame.
    fn assert_fills_frame(w: &LensWarp, raw: &LensWarp) {
        let s = raw.ratio(1, 0.5) / w.ratio(1, 0.5);
        for p in 0..3 {
            for i in 0..=20 {
                let r = i as f32 / 20.0;
                let k = raw.ratio(p, r) / w.ratio(p, r);
                assert!((k - s).abs() < 1e-4 * s, "plane {p} r {r}: {k} vs {s}");
            }
        }
    }

    fn rectilinear2_params(k: &[f64; 15], valid: [f64; 2], c: [f64; 2], recip: u32) -> Vec<u8> {
        let mut b = 1u32.to_be_bytes().to_vec();
        for v in k.iter().chain(&[0.0, 0.0]).chain(&valid).chain(&c) {
            b.extend(v.to_be_bytes());
        }
        b.extend(recip.to_be_bytes());
        b
    }

    #[test]
    fn rectilinear2_fisheye_and_the_skip_rule() {
        let mut k = [0.0; 15];
        k[0] = 1.0;
        k[3] = 0.05; // an odd power: r³
        let wr2 = rectilinear2_params(&k, [0.0, 0.8], [0.5, 0.5], 0);
        let wr = rectilinear_params(&[[0.9, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        // Optional WarpRectilinear2 replaces the WarpRectilinear right after it.
        let skip = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 1, wr2.clone()),
            (WARP_RECTILINEAR_ID, 1, wr.clone()),
        ]));
        assert_eq!(skip.len(), 1);
        let f = skip[0].planes[0].factor(0.5);
        assert!((f - (1.0 + 0.05 * 0.125)).abs() < 1e-12, "{f}");
        // Past the valid radius the polynomial holds its value there.
        assert_eq!(skip[0].planes[0].factor(1.0), skip[0].planes[0].factor(0.8));
        // Required: both apply. Something in between: both apply.
        let both = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 0, wr2.clone()),
            (WARP_RECTILINEAR_ID, 1, wr.clone()),
        ]));
        assert_eq!(both.len(), 2);
        let gap = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 1, wr2.clone()),
            (GAIN_MAP_ID, 1, vec![0; 4]),
            (WARP_RECTILINEAR_ID, 1, wr),
        ]));
        assert_eq!(gap.len(), 2);
        // Reciprocal: r_real = r / f.
        let recip = parse_warps(&list_with_flags(&[(
            WARP_RECTILINEAR2_ID,
            0,
            rectilinear2_params(&k, [0.0, 1.0], [0.5, 0.5], 1),
        )]));
        let f = recip[0].planes[0].factor(0.5);
        assert!((f - 1.0 / (1.0 + 0.05 * 0.125)).abs() < 1e-12);
        // Fisheye: f = (k0 θ + k1 θ³ …) / r, θ = atan r.
        let mut fe = 1u32.to_be_bytes().to_vec();
        for v in [1.0f64, 0.1, 0.0, 0.0, 0.5, 0.5] {
            fe.extend(v.to_be_bytes());
        }
        let fish = parse_warps(&list_with_flags(&[(WARP_FISHEYE_ID, 0, fe)]));
        let t = 0.5f64.atan();
        let want = (t + 0.1 * t * t * t) / 0.5;
        assert!((fish[0].planes[0].factor(0.5) - want).abs() < 1e-12);
        assert!((fish[0].planes[0].factor(0.0) - 1.0).abs() < 1e-12);
    }

    /// Two warps with one centre compose: the result maps through the second, then the first.
    #[test]
    fn consecutive_warps_compose() {
        let a = rectilinear_params(&[[0.95, 0.05, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let b = rectilinear_params(&[[1.0, -0.02, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let f = StageFrame {
            stage: [300, 200],
            crop_origin: [0, 0],
            crop: [300, 200],
            orientation: Orient::Normal,
        };
        let warps = parse_warps(&opcode_list(&[
            (WARP_RECTILINEAR_ID, a),
            (WARP_RECTILINEAR_ID, b),
        ]));
        let w = unnormalised(&warps, &f);
        assert_fills_frame(&to_lens_warp(&warps, &f).unwrap(), &w);
        let (sx, sy) = (250.0f64, 30.0f64);
        let mid = spec_rectilinear([1.0, -0.02, 0.0, 0.0], [0.5, 0.5], f.stage, sx, sy);
        let want = spec_rectilinear([0.95, 0.05, 0.0, 0.0], [0.5, 0.5], f.stage, mid[0], mid[1]);
        let q = w.source(1, [300.0, 200.0], [sx as f32 + 0.5, sy as f32 + 0.5]);
        assert!(
            ((q[0] - 0.5) as f64 - want[0]).abs() < 0.05,
            "{q:?} vs {want:?}"
        );
        assert!(
            ((q[1] - 0.5) as f64 - want[1]).abs() < 0.05,
            "{q:?} vs {want:?}"
        );
    }

    #[test]
    fn unusable_warps_are_skipped() {
        let f = StageFrame {
            stage: [3000, 2000],
            crop_origin: [0, 0],
            crop: [3000, 2000],
            orientation: Orient::Normal,
        };
        let warp = |sets: &[[f64; 6]], c: [f64; 2]| {
            to_lens_warp(
                &parse_warps(&opcode_list(&[(
                    WARP_RECTILINEAR_ID,
                    rectilinear_params(sets, c),
                )])),
                &f,
            )
        };
        let plain = [0.97, 0.03, 0.0, 0.0, 0.0, 0.0];
        assert!(warp(&[plain], [0.5, 0.5]).is_some());
        // Identity (e.g. a Sigma fp or a manual lens).
        assert!(warp(&[[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]).is_none());
        // Tangential terms the radial model cannot carry (~5 px at the corner).
        assert!(warp(&[[0.97, 0.03, 0.0, 0.0, 1e-3, 0.0]], [0.5, 0.5]).is_none());
        // A tiny tangential part is dropped.
        assert!(warp(&[[0.97, 0.03, 0.0, 0.0, 1e-6, 0.0]], [0.5, 0.5]).is_some());
        // Two planes is neither one nor three.
        assert!(warp(&[plain, plain], [0.5, 0.5]).is_none());
        // Truncated and NaN parameters.
        let mut short = rectilinear_params(&[plain], [0.5, 0.5]);
        short.pop();
        assert!(parse_warps(&opcode_list(&[(WARP_RECTILINEAR_ID, short)])).is_empty());
        assert!(warp(&[[f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]).is_none());
        // Warps with different centres cannot be one radial map.
        let two = parse_warps(&opcode_list(&[
            (
                WARP_RECTILINEAR_ID,
                rectilinear_params(&[plain], [0.5, 0.5]),
            ),
            (
                WARP_RECTILINEAR_ID,
                rectilinear_params(&[plain], [0.4, 0.5]),
            ),
        ]));
        assert!(to_lens_warp(&two, &f).is_none());
    }

    fn vignette_params(k: [f64; 5], c: [f64; 2]) -> Vec<u8> {
        k.iter().chain(&c).flat_map(|v| v.to_be_bytes()).collect()
    }

    #[test]
    fn fix_vignette_radial_becomes_a_frame_gain_grid() {
        let k = [0.4, -0.1, 0.05, 0.0, 0.0];
        let list = opcode_list(&[(FIX_VIGNETTE_RADIAL_ID, vignette_params(k, [0.5, 0.5]))]);
        let v = parse_vignettes(&list);
        assert_eq!(v.len(), 1);
        let f = StageFrame {
            stage: [301, 201],
            crop_origin: [0, 0],
            crop: [301, 201],
            orientation: Orient::Rotate90,
        };
        let grid = vignette_grid(&[(v[0].clone(), f)]).unwrap();
        // The centre is flat; a corner gets the full polynomial at r ≈ 1.
        assert!((grid.gain_at(0.5, 0.5) - 1.0).abs() < 1e-4);
        let r2 = (150.5f64.powi(2) + 100.5f64.powi(2)) / (150f64.powi(2) + 100f64.powi(2));
        let want = 1.0 + 0.4 * r2 - 0.1 * r2 * r2 + 0.05 * r2 * r2 * r2;
        assert!((grid.gain_at(0.0, 0.0) as f64 - want).abs() < 1e-3);
        // Combined with a coarse per-site map, each grid becomes the product.
        let site = |g: f32| GainGrid {
            points: [1, 1],
            origin: [0.5, 0.5],
            spacing: [1.0, 1.0],
            gains: vec![g],
        };
        let map = GainMap {
            period: [2, 1],
            grids: vec![site(1.0), site(2.0)],
        };
        let both = with_radial(Some(map), grid.clone());
        assert_eq!(both.period, [2, 1]);
        let corner = grid.gain_at(0.0, 0.0);
        assert!((both.grids[1].gain_at(0.0, 0.0) - 2.0 * corner).abs() < 1e-4);
        assert!((both.grids[0].gain_at(0.5, 0.5) - 1.0).abs() < 1e-4);
        // Malformed parameters are ignored.
        assert!(parse_vignettes(&opcode_list(&[(FIX_VIGNETTE_RADIAL_ID, vec![0; 55])])).is_empty());
    }

    #[test]
    fn neutral_or_extreme_radial_vignetting_and_oversized_products_are_handled() {
        let f = StageFrame {
            stage: [300, 200],
            crop_origin: [0, 0],
            crop: [300, 200],
            orientation: Orient::Normal,
        };
        let grid = |k: [f64; 5]| {
            let v = parse_vignettes(&opcode_list(&[(
                FIX_VIGNETTE_RADIAL_ID,
                vignette_params(k, [0.5, 0.5]),
            )]));
            vignette_grid(&[(v[0].clone(), f)])
        };
        // Neutral (all within 0.1 % of 1), and gains outside the tool's range.
        assert!(grid([0.0005, 0.0, 0.0, 0.0, 0.0]).is_none());
        assert!(grid([9.0, 0.0, 0.0, 0.0, 0.0]).is_none());
        assert!(grid([-0.9, 0.0, 0.0, 0.0, 0.0]).is_none());
        let radial = grid([0.4, 0.0, 0.0, 0.0, 0.0]).unwrap();
        // 64 coarse cells: on the radial grid they would hold 64 × 33² gains, over the
        // probe limit, so each is multiplied on its own grid instead.
        let cell = GainGrid {
            points: [2, 2],
            origin: [0.0, 0.0],
            spacing: [1.0, 1.0],
            gains: vec![2.0; 4],
        };
        let map = GainMap {
            period: [8, 8],
            grids: vec![cell; 64],
        };
        let both = with_radial(Some(map), radial.clone());
        let total: usize = both.grids.iter().map(|g| g.gains.len()).sum();
        assert_eq!(total, 64 * 4);
        assert!(total <= ProbeValue::MAX_DATA);
        assert!((both.grids[5].gain_at(0.0, 0.0) - 2.0 * radial.gain_at(0.0, 0.0)).abs() < 1e-4);
    }

    #[test]
    fn skip_rule_needs_a_parsed_rectilinear2_and_newer_opcodes_are_ignored() {
        let wr = rectilinear_params(&[[0.9, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        // A malformed optional WarpRectilinear2 is not applied, so the legacy warp is.
        let warps = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 1, vec![0; 12]),
            (WARP_RECTILINEAR_ID, 1, wr.clone()),
        ]));
        assert_eq!(warps.len(), 1);
        assert_eq!(warps[0].planes[0].factor(0.3), 0.9);
        // An opcode newer than DNG 1.6.0.0 is skipped; the list goes on after it.
        let mut list = 2u32.to_be_bytes().to_vec();
        for (version, k0) in [([1u8, 7, 0, 0], 0.8f64), ([1u8, 6, 0, 0], 0.9)] {
            let p = rectilinear_params(&[[k0, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
            list.extend(WARP_RECTILINEAR_ID.to_be_bytes());
            list.extend(version);
            list.extend(1u32.to_be_bytes());
            list.extend((p.len() as u32).to_be_bytes());
            list.extend(p);
        }
        let warps = parse_warps(&list);
        assert_eq!(warps.len(), 1);
        assert_eq!(warps[0].planes[0].factor(0.3), 0.9);
    }
}
