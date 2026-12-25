use crate::io::{GainGrid, GainMap, LensWarp};
use crate::raw::Orient;
use crate::tool::ProbeValue;

pub(crate) const GAIN_MAP_ID: u32 = 9;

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
    fn grid(&self, map_plane: u32) -> GainGrid {
        let np = self.map_planes as usize;
        let gains = self
            .gains
            .iter()
            .skip(map_plane as usize)
            .step_by(np)
            .copied()
            .collect();
        GainGrid::new(
            [self.points_h, self.points_v],
            [self.origin_h as f32, self.origin_v as f32],
            [self.spacing_h as f32, self.spacing_v as f32],
            gains,
        )
        .expect("parse_gain_map checked the point and plane counts against the gains")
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

struct Op<'a> {
    id: u32,
    flags: u32,
    params: &'a [u8],
}

impl Op<'_> {
    fn optional(&self) -> bool {
        const OPTIONAL_FLAG_BIT: u32 = 1;
        self.flags & OPTIONAL_FLAG_BIT != 0
    }
}

const NEWEST_IMPLEMENTED_OPCODE_DNG_VERSION_1_6: u32 = 0x0106_0000;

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
        if version > NEWEST_IMPLEMENTED_OPCODE_DNG_VERSION_1_6 {
            continue;
        }
        out.push(Op { id, flags, params });
    }
    out
}

#[derive(Default)]
pub(crate) struct Opcodes {
    gain_maps: [Vec<OpcodeGainMap>; 2],
    vignettes: Vec<OpcodeVignette>,
    warps: Vec<OpcodeWarp>,
}

impl Opcodes {
    pub(crate) fn parsed(list2: &[u8], list3: &[u8]) -> Self {
        Self {
            gain_maps: [list2, list3].map(parse_gain_maps),
            vignettes: [list2, list3]
                .into_iter()
                .flat_map(parse_vignettes)
                .collect(),
            warps: parse_warps(list3),
        }
    }

    pub(crate) fn gain_map(&self, first_stage: Stage, layout: &Layout) -> Option<GainMap> {
        let [list2, list3] = &self.gain_maps;
        to_gain_map(&[(first_stage, list2), (Stage::Rgb, list3)], layout)
    }

    pub(crate) fn radial_vignetting(&self, frame: &StageFrame) -> Option<GainGrid> {
        vignette_grid(&self.vignettes, frame)
    }

    pub(crate) fn lens_warp(&self, frame: &StageFrame) -> Option<LensWarp> {
        to_lens_warp(&self.warps, frame)
    }
}

fn parse_gain_maps(list: &[u8]) -> Vec<OpcodeGainMap> {
    ops(list)
        .into_iter()
        .filter(|op| op.id == GAIN_MAP_ID)
        .filter_map(|op| parse_gain_map(op.params))
        .collect()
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
    let spaces_its_points =
        |spacing: f64, points: u32| (spacing > 0.0 && (spacing as f32) > 0.0) || points == 1;
    let finite = |v: f64| v.is_finite() && (v as f32).is_finite();
    let valid = m.points_v >= 1
        && m.points_h >= 1
        && m.map_planes >= 1
        && m.planes >= 1
        && m.row_pitch >= 1
        && m.col_pitch >= 1
        && spaces_its_points(m.spacing_v, m.points_v)
        && spaces_its_points(m.spacing_h, m.points_h)
        && finite(m.spacing_v)
        && finite(m.spacing_h)
        && finite(m.origin_v)
        && finite(m.origin_h)
        && n.checked_mul(4) == Some((params.len() - r.at) as u64);
    if !valid {
        return None;
    }
    const ANY_SPACING: f64 = 1.0;
    for (spacing, points) in [
        (&mut m.spacing_v, m.points_v),
        (&mut m.spacing_h, m.points_h),
    ] {
        if points == 1 {
            *spacing = ANY_SPACING;
        }
    }
    m.gains = (0..n).map(|_| r.f32()).collect::<Option<_>>()?;
    m.gains.iter().all(|g| g.is_finite()).then_some(m)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Cfa,
    Rgb,
}

pub(crate) struct Layout<'a> {
    pub stage: [u32; 2],
    pub crop_origin: [u32; 2],
    pub crop: [u32; 2],
    pub orientation: Orient,
    pub color: &'a dyn Fn(u32, u32) -> u8,
    pub cfa_period: [u32; 2],
}

pub(crate) const MAX_CELLS: u32 = 64;

fn to_gain_map(lists: &[(Stage, &[OpcodeGainMap])], l: &Layout) -> Option<GainMap> {
    let maps: Vec<(Stage, &OpcodeGainMap)> = lists
        .iter()
        .flat_map(|&(stage, maps)| maps.iter().map(move |m| (stage, m)))
        .filter(|(_, m)| {
            let pitch_within_an_8x8_period = m.row_pitch <= 8 && m.col_pitch <= 8;
            let covers_whole_stage = m.top < m.row_pitch
                && m.left < m.col_pitch
                && m.bottom >= l.stage[1]
                && m.right >= l.stage[0];
            pitch_within_an_8x8_period && covers_whole_stage
        })
        .collect();
    let swap = l.orientation.transposes();
    let pitch = |(stage, m): &(Stage, &OpcodeGainMap)| match stage {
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
    let most_points_per_cell = maps
        .iter()
        .map(|(_, m)| m.points_h as u64 * m.points_v as u64)
        .max()?;
    if most_points_per_cell * (pw * ph) as u64 > ProbeValue::MAX_DATA as u64 {
        return None;
    }
    let frame_space_planes: Vec<Vec<GainGrid>> = maps
        .iter()
        .map(|(stage, m)| {
            let n = match stage {
                Stage::Cfa => 1,
                Stage::Rgb => m.map_planes,
            };
            (0..n).map(|p| to_frame(&m.grid(p), l)).collect()
        })
        .collect();
    let [fw, fh] = if swap { [l.crop[1], l.crop[0]] } else { l.crop };
    let mut grids = Vec::with_capacity((period[0] * period[1]) as usize);
    for oy in 0..period[1] {
        for ox in 0..period[0] {
            let mut cell: Option<GainGrid> = None;
            let (cx, cy) = l.orientation.map(
                ox.min(fw - 1) as usize,
                oy.min(fh - 1) as usize,
                l.crop[0] as usize,
                l.crop[1] as usize,
            );
            let (sx, sy) = (cx as u32 + l.crop_origin[0], cy as u32 + l.crop_origin[1]);
            for (mi, &(stage, m)) in maps.iter().enumerate() {
                debug_assert!(m.left < m.col_pitch && m.top < m.row_pitch);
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
                        if c < m.plane || m.plane.checked_add(m.planes).is_none_or(|end| c >= end) {
                            continue;
                        }
                        (c - m.plane).min(m.map_planes - 1)
                    }
                };
                let grid = &frame_space_planes[mi][map_plane as usize];
                cell = Some(match cell {
                    None => grid.clone(),
                    Some(prev) => prev.times(grid),
                });
            }
            grids.push(cell.unwrap_or_else(|| {
                GainGrid::new([1, 1], [0.5, 0.5], [1.0, 1.0], vec![1.0])
                    .expect("one point holds one gain")
            }));
        }
    }
    Some(GainMap::new(period, grids).expect("one grid per cell of the period"))
}

fn to_frame(g: &GainGrid, l: &Layout) -> GainGrid {
    let stage_to_crop_pixel_centre_fractions = |i: usize| {
        let k = l.stage[i] as f32 / l.crop[i] as f32;
        (
            g.origin()[i] * k - l.crop_origin[i] as f32 / l.crop[i] as f32,
            g.spacing()[i] * k,
        )
    };
    let crop_axes = [
        stage_to_crop_pixel_centre_fractions(0),
        stage_to_crop_pixel_centre_fractions(1),
    ];
    let (swap, flip_x, flip_y) = l.orientation.fractional();
    let flips = [flip_x, flip_y];
    let crop_axis_read_by_frame_axis = if swap { [1, 0] } else { [0, 1] };
    let n = g.points().map(|p| p as usize);
    let mut origin = [0.0; 2];
    let mut spacing = [0.0; 2];
    let mut points = [0; 2];
    for a in 0..2 {
        let c = crop_axis_read_by_frame_axis[a];
        let (o, s) = crop_axes[c];
        points[a] = g.points()[c];
        spacing[a] = s;
        origin[a] = if flips[c] {
            1.0 - (o + s * (n[c] - 1) as f32)
        } else {
            o
        };
    }
    let mut gains = Vec::with_capacity(g.gains().len());
    for b in 0..points[1] as usize {
        for a in 0..points[0] as usize {
            let mut idx = [0usize; 2];
            idx[crop_axis_read_by_frame_axis[0]] = a;
            idx[crop_axis_read_by_frame_axis[1]] = b;
            for c in 0..2 {
                if flips[c] {
                    idx[c] = n[c] - 1 - idx[c];
                }
            }
            gains.push(g.gains()[idx[1] * n[0] + idx[0]]);
        }
    }
    GainGrid::new(points, origin, spacing, gains).expect("reorienting a grid keeps its point count")
}

fn lcm(a: u32, b: u32) -> u32 {
    crate::raw::lcm(a, b)
}

pub(crate) const WARP_RECTILINEAR_ID: u32 = 1;
pub(crate) const WARP_FISHEYE_ID: u32 = 2;
pub(crate) const FIX_VIGNETTE_RADIAL_ID: u32 = 3;
pub(crate) const WARP_RECTILINEAR2_ID: u32 = 14;

#[derive(Clone, Debug, PartialEq)]
enum Radial {
    Poly {
        k: Vec<f64>,
        clamp: [f64; 2],
        reciprocal: bool,
    },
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

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpcodeWarp {
    planes: Vec<Radial>,
    tangential: f64,
    centre: [f64; 2],
}

fn parse_warps(list: &[u8]) -> Vec<OpcodeWarp> {
    let mut out = Vec::new();
    let mut skip_next = false;
    for op in ops(list) {
        let skip = std::mem::take(&mut skip_next);
        let warp = match op.id {
            WARP_RECTILINEAR_ID | WARP_FISHEYE_ID if skip => continue,
            WARP_RECTILINEAR_ID => parse_rectilinear(op.params),
            WARP_FISHEYE_ID => parse_fisheye(op.params),
            WARP_RECTILINEAR2_ID => {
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
    const F64S_PER_SET: usize = 19;
    const RECIPROCAL_FLAG_BYTES: usize = 4;
    let (mut r, n) = warp_sets(params, F64S_PER_SET, RECIPROCAL_FLAG_BYTES)?;
    let mut sets = Vec::with_capacity(n);
    let mut tangential = 0.0f64;
    for _ in 0..n {
        let c: Vec<f64> = (0..F64S_PER_SET).map(|_| r.f64()).collect::<Option<_>>()?;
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct StageFrame {
    pub stage: [u32; 2],
    pub crop_origin: [u32; 2],
    pub crop: [u32; 2],
    pub orientation: Orient,
}

impl StageFrame {
    fn centre(&self, c: [f64; 2]) -> ([f64; 2], f64) {
        let last = [self.stage[0] as f64 - 1.0, self.stage[1] as f64 - 1.0];
        let p = [c[0] * last[0], c[1] * last[1]];
        let mx = p[0].abs().max((last[0] - p[0]).abs());
        let my = p[1].abs().max((last[1] - p[1]).abs());
        (p, (mx * mx + my * my).sqrt())
    }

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

const MAX_DROPPED_TANGENTIAL_SHIFT_STAGE_PX: f64 = 0.5;

fn tangential_shift_bound_px(m: f64, max_abs_kt: f64) -> f64 {
    4.0 * m * max_abs_kt
}

fn to_lens_warp(warps: &[OpcodeWarp], f: &StageFrame) -> Option<LensWarp> {
    let m = opcode_model(warps, f)?;
    crate::warp::fill_frame(m.centre, m.size, m.ratio)
}

struct OpcodeModel<F> {
    centre: [f32; 2],
    size: [f64; 2],
    ratio: F,
}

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
        || warps.iter().any(|w| {
            tangential_shift_bound_px(m, w.tangential) > MAX_DROPPED_TANGENTIAL_SHIFT_STAGE_PX
        })
    {
        return None;
    }
    let frame_radius_to_stage_radius = f.frame_radius(c) / m;
    let (swap, _, _) = f.orientation.fractional();
    let [cw, ch] = f.crop.map(|v| v as f64);
    let size = if swap { [ch, cw] } else { [cw, ch] };
    let ratio = move |plane: usize, r: f64| {
        let mut x = r * frame_radius_to_stage_radius;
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

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpcodeVignette {
    k: [f64; 5],
    centre: [f64; 2],
}

fn parse_vignettes(list: &[u8]) -> Vec<OpcodeVignette> {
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

const VIGNETTE_TOOL_GAIN_RANGE: [f32; 2] = [0.25, 8.0];

fn accepted_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(VIGNETTE_TOOL_GAIN_RANGE[0], VIGNETTE_TOOL_GAIN_RANGE[1])
    } else if gain.is_sign_positive() {
        VIGNETTE_TOOL_GAIN_RANGE[1]
    } else {
        VIGNETTE_TOOL_GAIN_RANGE[0]
    }
}

pub(crate) fn within_the_gains_shading_tools_accept(map: GainMap) -> GainMap {
    map.map_grids(|grid| {
        let gains = grid.gains().iter().copied().map(accepted_gain).collect();
        GainGrid::new(grid.points(), grid.origin(), grid.spacing(), gains)
            .expect("clamping gains keeps their count")
    })
}

const VIGNETTE_GRID_SIDE: u32 = 33;

fn vignette_grid(vignettes: &[OpcodeVignette], f: &StageFrame) -> Option<GainGrid> {
    if vignettes.is_empty() || !f.valid() {
        return None;
    }
    let n = VIGNETTE_GRID_SIDE;
    let mut gains = Vec::with_capacity((n * n) as usize);
    for j in 0..n {
        for i in 0..n {
            let (u, v) = (i as f64 / (n - 1) as f64, j as f64 / (n - 1) as f64);
            let p = f.stage_pos(u, v);
            let mut g = 1.0f64;
            for op in vignettes {
                let (c, m) = f.centre(op.centre);
                let r2 = ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2)) / (m * m).max(1e-12);
                g *= 1.0 + op.k.iter().rev().fold(0.0, |acc, k| (acc + k) * r2);
            }
            if !g.is_finite() {
                return None;
            }
            gains.push(accepted_gain(g as f32));
        }
    }
    if gains.iter().all(|g| (g - 1.0).abs() < 1e-3) {
        return None;
    }
    Some(
        GainGrid::new([n, n], [0.0, 0.0], [1.0 / (n - 1) as f32; 2], gains)
            .expect("one gain per point of the vignette grid"),
    )
}

pub(crate) fn with_radial(map: Option<GainMap>, radial: GainGrid) -> GainMap {
    match map {
        None => GainMap::single(radial),
        Some(m) => {
            let dense = |a: &GainGrid| a.gains().len();
            let on_denser: usize = m.grids().iter().map(|g| dense(g).max(dense(&radial))).sum();
            let may_grow = on_denser <= ProbeValue::MAX_DATA;
            m.map_grids(|g| {
                if !may_grow || dense(&g) >= dense(&radial) {
                    g.times(&radial)
                } else {
                    radial.clone().times(&g)
                }
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::Size;

    pub(crate) struct GainMapGrid {
        pub(crate) area: [u32; 4],
        pub(crate) plane: [u32; 2],
        pub(crate) pitch: [u32; 2],
        pub(crate) points: [u32; 2],
        pub(crate) spacing: [f64; 2],
        pub(crate) origin: [f64; 2],
        pub(crate) map_planes: u32,
    }

    pub(crate) fn gain_map_params(grid: GainMapGrid, gains: &[f32]) -> Vec<u8> {
        let GainMapGrid {
            area,
            plane,
            pitch,
            points,
            spacing,
            origin,
            map_planes,
        } = grid;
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

    pub(crate) fn opcode_list(ops: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = (ops.len() as u32).to_be_bytes().to_vec();
        for (id, p) in ops {
            b.extend(id.to_be_bytes());
            const DNG_VERSION_1_3_0_0: [u8; 4] = [1, 3, 0, 0];
            const OPTIONAL_FLAG: u32 = 1;
            b.extend(DNG_VERSION_1_3_0_0);
            b.extend(OPTIONAL_FLAG.to_be_bytes());
            b.extend((p.len() as u32).to_be_bytes());
            b.extend(p);
        }
        b
    }

    fn bayer_maps(w: u32, h: u32) -> Vec<u8> {
        let ops: Vec<(u32, Vec<u8>)> = (0..4u32)
            .map(|site| {
                let gains: Vec<f32> = (0..6).map(|i| (10 * site + i) as f32).collect();
                (
                    GAIN_MAP_ID,
                    gain_map_params(
                        GainMapGrid {
                            area: [site / 2, site % 2, h, w],
                            plane: [0, 1],
                            pitch: [2, 2],
                            points: [2, 3],
                            spacing: [1.0, 0.5],
                            origin: [0.0, 0.0],
                            map_planes: 1,
                        },
                        &gains,
                    ),
                )
            })
            .collect();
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
        assert_eq!(
            parse_gain_maps(&full[..full.len() - 3]).len(),
            3,
            "truncated inside the last map: the first three survive"
        );
        assert!(parse_gain_maps(&[]).is_empty());
        assert!(parse_gain_maps(&[0, 0, 0]).is_empty());
        let bad = gain_map_params(
            GainMapGrid {
                area: [0, 0, 10, 10],
                plane: [0, 1],
                pitch: [1, 1],
                points: [2, 2],
                spacing: [1.0, 1.0],
                origin: [0.0, 0.0],
                map_planes: 1,
            },
            &[1.0, 1.0, 1.0],
        );
        assert!(parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, bad)])).is_empty());
        let bad = gain_map_params(
            GainMapGrid {
                area: [0, 0, 10, 10],
                plane: [0, 1],
                pitch: [1, 1],
                points: [2, 1],
                spacing: [0.0, 1.0],
                origin: [0.0, 0.0],
                map_planes: 1,
            },
            &[1.0, 1.0],
        );
        assert!(parse_gain_maps(&opcode_list(&[(GAIN_MAP_ID, bad)])).is_empty());
    }

    fn one_point_map(area: [u32; 4], gains: &[f32]) -> (u32, Vec<u8>) {
        let grid = GainMapGrid {
            area,
            plane: [0, 1],
            pitch: [1, 1],
            points: [1, 1],
            spacing: [0.0, 0.0],
            origin: [0.0, 0.0],
            map_planes: 1,
        };
        (GAIN_MAP_ID, gain_map_params(grid, gains))
    }

    #[test]
    fn one_malformed_map_does_not_drop_the_maps_after_it() {
        let area = [0, 0, 10, 10];
        let list = opcode_list(&[
            one_point_map(area, &[1.5]),
            one_point_map(area, &[]),
            one_point_map(area, &[f32::NAN]),
            one_point_map(area, &[2.0]),
        ]);
        let gains: Vec<Vec<f32>> = parse_gain_maps(&list)
            .into_iter()
            .map(|m| m.gains)
            .collect();
        assert_eq!(gains, [vec![1.5], vec![2.0]]);
    }

    #[test]
    fn a_map_of_one_point_needs_no_spacing() {
        let maps = parse_gain_maps(&opcode_list(&[one_point_map([0, 0, 10, 10], &[1.5])]));
        assert_eq!(maps[0].grid(0).gain_at(0.7, 0.2), 1.5);
    }

    #[test]
    fn gains_outside_the_accepted_range_are_clamped_and_the_rest_kept() {
        let grid = GainGrid::new([3, 1], [0.0, 0.5], [0.5, 1.0], vec![0.0, 2.0, 40.0]).unwrap();
        let kept = within_the_gains_shading_tools_accept(GainMap::single(grid));
        assert_eq!(kept.grids()[0].gains(), [0.25, 2.0, 8.0]);
    }

    fn stage_gain(m: &OpcodeGainMap, plane: u32, stage: [u32; 2], x: u32, y: u32) -> f32 {
        m.grid(plane).gain_at(
            (x as f32 + 0.5) / stage[0] as f32,
            (y as f32 + 0.5) / stage[1] as f32,
        )
    }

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
            let gm = to_gain_map(&[(Stage::Cfa, &maps)], &layout).unwrap();
            assert_eq!(gm.period(), [2, 2]);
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
        let mut gains = Vec::new();
        for _ in 0..4 {
            gains.extend([2.0f32, 3.0, 4.0]);
        }
        let p = gain_map_params(
            GainMapGrid {
                area: [0, 0, 4, 4],
                plane: [0, 3],
                pitch: [1, 1],
                points: [2, 2],
                spacing: [1.0, 1.0],
                origin: [0.0, 0.0],
                map_planes: 3,
            },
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
        let gm = to_gain_map(&[(Stage::Rgb, &maps)], &layout).unwrap();
        assert_eq!(
            gm.period(),
            [2, 2],
            "pitch 1, but per-colour planes repeat with the CFA"
        );
        let size = Size::new(4, 4);
        assert_eq!(gm.gain_at(0, 0, size), 2.0);
        assert_eq!(gm.gain_at(1, 0, size), 3.0);
        assert_eq!(gm.gain_at(0, 1, size), 3.0);
        assert_eq!(gm.gain_at(3, 3, size), 4.0);
    }

    #[test]
    fn partial_maps_and_wrong_planes_are_skipped() {
        let p = gain_map_params(
            GainMapGrid {
                area: [0, 0, 5, 10],
                plane: [0, 1],
                pitch: [1, 1],
                points: [1, 1],
                spacing: [1.0, 1.0],
                origin: [0.0, 0.0],
                map_planes: 1,
            },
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
        assert!(to_gain_map(&[(Stage::Cfa, &maps)], &layout).is_none());
    }

    #[test]
    fn crafted_maps_with_huge_periods_are_rejected_quickly() {
        let mut ops = Vec::new();
        for pitch in [3u32, 5, 7, 8] {
            ops.push((
                GAIN_MAP_ID,
                gain_map_params(
                    GainMapGrid {
                        area: [0, 0, 64, 64],
                        plane: [0, 1],
                        pitch: [pitch, pitch],
                        points: [1, 1],
                        spacing: [1.0, 1.0],
                        origin: [0.0, 0.0],
                        map_planes: 1,
                    },
                    &[1.0],
                ),
            ));
        }
        let big: Vec<f32> = vec![1.0; 100 * 100];
        ops.push((
            GAIN_MAP_ID,
            gain_map_params(
                GainMapGrid {
                    area: [0, 0, 64, 64],
                    plane: [0, 1],
                    pitch: [1, 1],
                    points: [100, 100],
                    spacing: [0.01, 0.01],
                    origin: [0.0, 0.0],
                    map_planes: 1,
                },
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
        assert!(to_gain_map(&[(Stage::Cfa, &maps)], &layout).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(to_gain_map(&[(Stage::Cfa, &maps[4..5])], &layout).is_some());
        assert!(to_gain_map(&[(Stage::Cfa, &maps[3..5])], &layout).is_none());
    }

    pub(crate) fn rectilinear_params(sets: &[[f64; 6]], centre: [f64; 2]) -> Vec<u8> {
        let mut b = (sets.len() as u32).to_be_bytes().to_vec();
        for v in sets.iter().flatten().chain(&centre) {
            b.extend(v.to_be_bytes());
        }
        b
    }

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

    fn unnormalised(warps: &[OpcodeWarp], f: &StageFrame) -> LensWarp {
        let m = opcode_model(warps, f).unwrap();
        crate::warp::from_fn(m.centre, |p, r| (m.ratio)(p, r as f64)).unwrap()
    }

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
        let odd_power_r3 = 3;
        k[odd_power_r3] = 0.05;
        let wr2 = rectilinear2_params(&k, [0.0, 0.8], [0.5, 0.5], 0);
        let wr = rectilinear_params(&[[0.9, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let skip = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 1, wr2.clone()),
            (WARP_RECTILINEAR_ID, 1, wr.clone()),
        ]));
        assert_eq!(skip.len(), 1);
        let f = skip[0].planes[0].factor(0.5);
        assert!((f - (1.0 + 0.05 * 0.125)).abs() < 1e-12, "{f}");
        assert_eq!(
            skip[0].planes[0].factor(1.0),
            skip[0].planes[0].factor(0.8),
            "past the valid radius the polynomial holds its value there"
        );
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
        let recip = parse_warps(&list_with_flags(&[(
            WARP_RECTILINEAR2_ID,
            0,
            rectilinear2_params(&k, [0.0, 1.0], [0.5, 0.5], 1),
        )]));
        let f = recip[0].planes[0].factor(0.5);
        assert!((f - 1.0 / (1.0 + 0.05 * 0.125)).abs() < 1e-12);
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
        assert!(
            warp(&[[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]).is_none(),
            "identity (e.g. a Sigma fp or a manual lens)"
        );
        assert!(
            warp(&[[0.97, 0.03, 0.0, 0.0, 1e-3, 0.0]], [0.5, 0.5]).is_none(),
            "tangential terms the radial model cannot carry (~5 px at the corner)"
        );
        assert!(
            warp(&[[0.97, 0.03, 0.0, 0.0, 1e-6, 0.0]], [0.5, 0.5]).is_some(),
            "a tiny tangential part is dropped"
        );
        assert!(
            warp(&[plain, plain], [0.5, 0.5]).is_none(),
            "two planes is neither one nor three"
        );
        let mut short = rectilinear_params(&[plain], [0.5, 0.5]);
        short.pop();
        assert!(parse_warps(&opcode_list(&[(WARP_RECTILINEAR_ID, short)])).is_empty());
        assert!(warp(&[[f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]).is_none());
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
        let grid = vignette_grid(&v[..1], &f).unwrap();
        assert!(
            (grid.gain_at(0.5, 0.5) - 1.0).abs() < 1e-4,
            "the centre is flat; a corner gets the full polynomial at r ≈ 1"
        );
        let r2 = (150.5f64.powi(2) + 100.5f64.powi(2)) / (150f64.powi(2) + 100f64.powi(2));
        let want = 1.0 + 0.4 * r2 - 0.1 * r2 * r2 + 0.05 * r2 * r2 * r2;
        assert!((grid.gain_at(0.0, 0.0) as f64 - want).abs() < 1e-3);
        let site = |g: f32| GainGrid::new([1, 1], [0.5, 0.5], [1.0, 1.0], vec![g]).unwrap();
        let map = GainMap::new([2, 1], vec![site(1.0), site(2.0)]).unwrap();
        let both = with_radial(Some(map), grid.clone());
        assert_eq!(both.period(), [2, 1]);
        let corner = grid.gain_at(0.0, 0.0);
        assert!((both.grids()[1].gain_at(0.0, 0.0) - 2.0 * corner).abs() < 1e-4);
        assert!((both.grids()[0].gain_at(0.5, 0.5) - 1.0).abs() < 1e-4);
        assert!(
            parse_vignettes(&opcode_list(&[(FIX_VIGNETTE_RADIAL_ID, vec![0; 55])])).is_empty(),
            "malformed parameters are ignored"
        );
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
            vignette_grid(&v[..1], &f)
        };
        assert!(
            grid([0.0005, 0.0, 0.0, 0.0, 0.0]).is_none(),
            "neutral (all within 0.1 % of 1)"
        );
        let corner = |k: f64| grid([k, 0.0, 0.0, 0.0, 0.0]).unwrap().gain_at(0.0, 0.0);
        assert_eq!(corner(9.0), VIGNETTE_TOOL_GAIN_RANGE[1]);
        assert_eq!(corner(-0.9), VIGNETTE_TOOL_GAIN_RANGE[0]);
        let radial = grid([0.4, 0.0, 0.0, 0.0, 0.0]).unwrap();
        let cell = GainGrid::new([2, 2], [0.0, 0.0], [1.0, 1.0], vec![2.0; 4]).unwrap();
        let map = GainMap::new([8, 8], vec![cell; 64]).unwrap();
        let both = with_radial(Some(map), radial.clone());
        let total: usize = both.grids().iter().map(|g| g.gains().len()).sum();
        assert_eq!(total, 64 * 4);
        assert!(total <= ProbeValue::MAX_DATA);
        assert!((both.grids()[5].gain_at(0.0, 0.0) - 2.0 * radial.gain_at(0.0, 0.0)).abs() < 1e-4);
    }

    #[test]
    fn skip_rule_needs_a_parsed_rectilinear2_and_newer_opcodes_are_ignored() {
        let wr = rectilinear_params(&[[0.9, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let warps = parse_warps(&list_with_flags(&[
            (WARP_RECTILINEAR2_ID, 1, vec![0; 12]),
            (WARP_RECTILINEAR_ID, 1, wr.clone()),
        ]));
        assert_eq!(warps.len(), 1);
        assert_eq!(warps[0].planes[0].factor(0.3), 0.9);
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
