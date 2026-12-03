//! DNG opcode lists → [`GainMap`]: the `GainMap` opcode (ID 9) that phones and some cameras
//! use for lens shading (often one map per Bayer site). Other opcodes are ignored.
//!
//! Layout (DNG 1.7, all big-endian): a list is a `u32` count, then per opcode its ID,
//! DNG version, flags and parameter byte count (`u32` each) and the parameters. GainMap
//! parameters are Top, Left, Bottom, Right, Plane, Planes, RowPitch, ColPitch, MapPointsV,
//! MapPointsH (`u32`), MapSpacingV, MapSpacingH, MapOriginV, MapOriginH (`f64`), MapPlanes
//! (`u32`) and `MapPointsV × MapPointsH × MapPlanes` `f32` gains (plane-interleaved).
//! Map positions are fractions of the opcode list's stage image, at pixel centres.

use crate::io::{GainGrid, GainMap};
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

/// Every well-formed GainMap of one opcode list. Parsing stops at the first malformed
/// opcode (the rest of the list cannot be located), keeping the maps before it.
pub(crate) fn parse_gain_maps(list: &[u8]) -> Vec<OpcodeGainMap> {
    let mut out = Vec::new();
    let mut r = Reader { buf: list, at: 0 };
    let Some(count) = r.u32() else {
        return out;
    };
    for _ in 0..count {
        let (Some(id), Some(_version), Some(_flags), Some(size)) =
            (r.u32(), r.u32(), r.u32(), r.u32())
        else {
            break;
        };
        let Some(params) = r
            .at
            .checked_add(size as usize)
            .and_then(|end| list.get(r.at..end))
        else {
            break;
        };
        r.at += size as usize;
        if id == GAIN_MAP_ID {
            match parse_gain_map(params) {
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
        Stage::Rgb => [lcm(m.col_pitch, l.cfa_period[0]), lcm(m.row_pitch, l.cfa_period[1])],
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
        if swap {
            [l.crop[1], l.crop[0]]
        } else {
            l.crop
        }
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
}
