use crate::calibration::CameraCalibration;
use crate::color::{
    Chromaticity, ColorSpace, Primaries, TransferFn, WorkingSpace, bradford, rgb_matrix,
};
use crate::edit::{EditRecord, SavedRecord, SourceId};
use crate::files::{Durability, write_atomic};
use crate::geom::{Mat3, Size};
use crate::noise::NoiseModel;
use crate::parallel::fill_rows_in_parallel;
use crate::raw::Original;
use crate::util::hash_bytes;
pub use crate::warp::LensWarp;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("decode: {0}")]
    Decode(String),
    #[error("image {width}×{height} exceeds the {max_megapixels} MP decode limit")]
    TooLarge {
        width: u32,
        height: u32,
        max_megapixels: u32,
    },
    #[error("edit record: {0}")]
    Record(#[from] serde_json::Error),
}

pub(crate) const PX_PER_MEGAPIXEL: u64 = 1_000_000;

pub(crate) fn exceeds_megapixels(size: Size, max_megapixels: u32) -> bool {
    max_megapixels > 0 && size.w as u64 * size.h as u64 > max_megapixels as u64 * PX_PER_MEGAPIXEL
}

pub fn check_megapixels(width: u32, height: u32, max_megapixels: u32) -> Result<(), IoError> {
    if exceeds_megapixels(Size::new(width, height), max_megapixels) {
        return Err(IoError::TooLarge {
            width,
            height,
            max_megapixels,
        });
    }
    Ok(())
}

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

pub trait SourceIo: Send + Sync {
    fn id(&self) -> SourceId;
    fn read(&self) -> Result<Box<dyn ReadSeek>, IoError>;
    fn bytes(&self) -> Option<std::sync::Arc<Vec<u8>>> {
        None
    }
}

pub struct PathSource(pub PathBuf);

impl SourceIo for PathSource {
    fn id(&self) -> SourceId {
        let p = self.0.canonicalize().unwrap_or_else(|_| self.0.clone());
        SourceId(p.to_string_lossy().into_owned())
    }
    fn read(&self) -> Result<Box<dyn ReadSeek>, IoError> {
        Ok(Box::new(std::io::BufReader::new(std::fs::File::open(
            &self.0,
        )?)))
    }
}

struct SharedBytes(std::sync::Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub struct MemorySource {
    pub id: SourceId,
    pub bytes: std::sync::Arc<Vec<u8>>,
}

impl SourceIo for MemorySource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }
    fn read(&self) -> Result<Box<dyn ReadSeek>, IoError> {
        Ok(Box::new(Cursor::new(SharedBytes(self.bytes.clone()))))
    }
    fn bytes(&self) -> Option<std::sync::Arc<Vec<u8>>> {
        Some(self.bytes.clone())
    }
}

pub trait EditStore: Send + Sync {
    fn load(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError>;
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError>;
}

pub struct SidecarStore;

impl SidecarStore {
    pub fn path_for(id: &SourceId) -> PathBuf {
        PathBuf::from(format!("{}.prism.json", id.0))
    }
}

impl EditStore for SidecarStore {
    fn load(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        load_json(&Self::path_for(id))
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        save_json(&Self::path_for(id), rec)
    }
}

pub struct CatalogStore {
    pub dir: PathBuf,
}

impl CatalogStore {
    pub fn file_name_for(id: &SourceId) -> String {
        format!("{:016x}.json", hash_bytes(id.0.as_bytes()))
    }

    pub fn path_for(&self, id: &SourceId) -> PathBuf {
        self.dir.join(Self::file_name_for(id))
    }
}

impl EditStore for CatalogStore {
    fn load(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        load_json(&self.path_for(id))
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        save_json(&self.path_for(id), rec)
    }
}

fn load_json(p: &Path) -> Result<Option<SavedRecord>, IoError> {
    match std::fs::read(p) {
        Ok(b) => Ok(Some(SavedRecord::from_json(&b)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save_json(p: &Path, rec: &EditRecord) -> Result<(), IoError> {
    let json = serde_json::to_vec_pretty(rec)?;
    Ok(write_atomic(p, &json, Durability::SyncedToDisk)?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cfa {
    pub width: u32,
    pub height: u32,
    pub colors: Vec<u8>,
}

impl Cfa {
    pub const MAX: u32 = 8;

    pub fn new(width: u32, height: u32, colors: Vec<u8>) -> Self {
        assert!(width >= 1 && height >= 1 && width <= Self::MAX && height <= Self::MAX);
        assert_eq!(colors.len(), (width * height) as usize);
        Self {
            width,
            height,
            colors,
        }
    }

    pub fn bayer(name: &str) -> Self {
        let colors = name
            .chars()
            .map(|c| match c {
                'R' => 0,
                'G' => 1,
                _ => 2,
            })
            .collect();
        Self::new(2, 2, colors)
    }

    pub fn color_at(&self, x: u32, y: u32) -> u8 {
        self.colors[((y % self.height) * self.width + x % self.width) as usize]
    }

    pub(crate) fn samples_averaged_by_binning(&self, bin: u32) -> [f32; 3] {
        let sites_in_a_bin = (bin.max(1) * bin.max(1)) as f32;
        let period = self.colors.len() as f32;
        std::array::from_fn(|c| {
            let sites_of_colour = self.colors.iter().filter(|v| **v as usize == c).count();
            (sites_in_a_bin * sites_of_colour as f32 / period).max(1.0)
        })
    }
}

#[derive(Clone, Debug)]
pub struct Mosaic {
    pub cfa: Cfa,
    pub data: Vec<f32>,
    pub wb: [f32; 3],
    pub cam_to_xyz: Mat3,
    pub noise: NoiseModel,
}

impl Mosaic {
    pub(crate) fn white_balance_row(&self, first_x: usize, y: usize, row: &mut [f32]) {
        const VECTORIZABLE_BLOCK: usize = 64;
        let period = self.cfa.width as usize;
        let gains: Vec<f32> = (0..period * VECTORIZABLE_BLOCK.div_ceil(period))
            .map(|i| self.wb[self.cfa.color_at((first_x + i) as u32, y as u32).min(2) as usize])
            .collect();
        for block in row.chunks_mut(gains.len()) {
            for (level, gain) in block.iter_mut().zip(&gains) {
                *level *= gain;
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LensInfo {
    pub camera_make: String,
    pub camera_model: String,
    pub lens_make: String,
    pub lens_model: String,
    pub focal_length: Option<f32>,
    pub f_number: Option<f32>,
    pub crop_factor: Option<f32>,
}

const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
const LARGEST_FOCAL_PER_SENSOR_DIAGONAL: f32 = 1000.0;
const UNKNOWN_FOCAL_PER_SENSOR_DIAGONAL: f32 = 0.0;

pub fn focal_per_sensor_diagonal(lens: Option<&LensInfo>) -> f32 {
    let known = |x: &f32| x.is_finite() && *x > 0.0;
    let of_a_known_lens = lens.and_then(|lens| {
        let focal_mm = lens.focal_length.filter(known)?;
        let sensor_diagonal_mm = FULL_FRAME_DIAGONAL_MM / lens.crop_factor.filter(known)?;
        Some((focal_mm / sensor_diagonal_mm).min(LARGEST_FOCAL_PER_SENSOR_DIAGONAL))
    });
    of_a_known_lens.unwrap_or(UNKNOWN_FOCAL_PER_SENSOR_DIAGONAL)
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum GainMapError {
    #[error("a gain map repeats over at least one pixel each way, not a period of {0:?}")]
    EmptyPeriod([u32; 2]),
    #[error("a gain map with period {period:?} holds {expected} grids, not {found}")]
    GridCount {
        period: [u32; 2],
        expected: u64,
        found: usize,
    },
    #[error("a gain grid has at least one point each way, not {0:?}")]
    EmptyGrid([u32; 2]),
    #[error("a gain grid of {points:?} points holds {expected} gains, not {found}")]
    GainCount {
        points: [u32; 2],
        expected: u64,
        found: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct GainMap {
    period: [u32; 2],
    grids: Vec<GainGrid>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GainGrid {
    points: [u32; 2],
    origin: [f32; 2],
    spacing: [f32; 2],
    gains: Vec<f32>,
}

fn cell_count(n: [u32; 2]) -> u64 {
    n[0] as u64 * n[1] as u64
}

impl GainGrid {
    pub fn new(
        points: [u32; 2],
        origin: [f32; 2],
        spacing: [f32; 2],
        gains: Vec<f32>,
    ) -> Result<GainGrid, GainMapError> {
        if points.contains(&0) {
            return Err(GainMapError::EmptyGrid(points));
        }
        let expected = cell_count(points);
        if gains.len() as u64 != expected {
            return Err(GainMapError::GainCount {
                points,
                expected,
                found: gains.len(),
            });
        }
        Ok(GainGrid {
            points,
            origin,
            spacing,
            gains,
        })
    }

    pub fn points(&self) -> [u32; 2] {
        self.points
    }

    pub fn origin(&self) -> [f32; 2] {
        self.origin
    }

    pub fn spacing(&self) -> [f32; 2] {
        self.spacing
    }

    pub fn gains(&self) -> &[f32] {
        &self.gains
    }

    pub(crate) fn times(mut self, other: &GainGrid) -> GainGrid {
        let nx = self.points[0] as usize;
        let ([ox, oy], [sx, sy]) = (self.origin, self.spacing);
        for (i, g) in self.gains.iter_mut().enumerate() {
            let (x, y) = ((i % nx) as f32, (i / nx) as f32);
            let other_gain = other.gain_at(ox + sx * x, oy + sy * y);
            *g = if *g == 0.0 || other_gain == 0.0 {
                0.0
            } else {
                (*g * other_gain).clamp(-f32::MAX, f32::MAX)
            };
        }
        self
    }

    pub fn gain_at(&self, u: f32, v: f32) -> f32 {
        self.gain_between(self.knots_across(u), self.knots_down(v))
    }

    fn knots_across(&self, u: f32) -> KnotsAround {
        KnotsAround::position(u, self.origin[0], self.spacing[0], self.points[0] as usize)
    }

    fn knots_down(&self, v: f32) -> KnotsAround {
        KnotsAround::position(v, self.origin[1], self.spacing[1], self.points[1] as usize)
    }

    fn gain_between(&self, across: KnotsAround, down: KnotsAround) -> f32 {
        let nx = self.points[0] as usize;
        let g = |x: usize, y: usize| self.gains[y * nx + x];
        let (x0, x1, fx) = (across.low, across.high, across.toward_high);
        let (y0, y1, fy) = (down.low, down.high, down.toward_high);
        let top = g(x0, y0) + (g(x1, y0) - g(x0, y0)) * fx;
        let bottom = g(x0, y1) + (g(x1, y1) - g(x0, y1)) * fx;
        top + (bottom - top) * fy
    }
}

#[derive(Clone, Copy, Debug)]
struct KnotsAround {
    low: usize,
    high: usize,
    toward_high: f32,
}

impl KnotsAround {
    fn position(at: f32, origin: f32, spacing: f32, knots: usize) -> Self {
        let t = ((at - origin) / spacing).clamp(0.0, (knots - 1) as f32);
        let low = (t.floor() as usize).min(knots.saturating_sub(2));
        Self {
            low,
            high: (low + 1).min(knots - 1),
            toward_high: t - low as f32,
        }
    }
}

fn centre_of_pixel(at: u32, length: u32) -> f32 {
    (at as f32 + 0.5) / length.max(1) as f32
}

#[derive(Clone, Debug)]
pub(crate) struct GainRows {
    map: Arc<GainMap>,
    size: Size,
    knots_across_by_row_phase: Vec<KnotsAround>,
}

impl GainRows {
    pub(crate) fn of(map: Arc<GainMap>, size: Size) -> Self {
        let [columns, rows] = map.period.map(|p| p as usize);
        let knots_across_by_row_phase = (0..rows)
            .flat_map(|row_phase| (0..size.w).map(move |x| (row_phase, x)))
            .map(|(row_phase, x)| {
                let grid = &map.grids[row_phase * columns + x as usize % columns];
                grid.knots_across(centre_of_pixel(x, size.w))
            })
            .collect();
        Self {
            map,
            size,
            knots_across_by_row_phase,
        }
    }

    pub(crate) fn fill(&self, first_x: usize, y: usize, gains: &mut [f32]) {
        let [columns, rows] = self.map.period.map(|p| p as usize);
        let row_phase = y % rows;
        let row = row_phase * self.size.w as usize;
        let knots = &self.knots_across_by_row_phase[row + first_x..][..gains.len()];
        let v = centre_of_pixel(y as u32, self.size.h);
        for column_phase in 0..columns {
            let grid = &self.map.grids[row_phase * columns + column_phase];
            let down = grid.knots_down(v);
            let first = (column_phase + columns - first_x % columns) % columns;
            for (gain, across) in gains.iter_mut().zip(knots).skip(first).step_by(columns) {
                *gain = grid.gain_between(*across, down);
            }
        }
    }
}

impl GainMap {
    pub fn new(period: [u32; 2], grids: Vec<GainGrid>) -> Result<GainMap, GainMapError> {
        if period.contains(&0) {
            return Err(GainMapError::EmptyPeriod(period));
        }
        let expected = cell_count(period);
        if grids.len() as u64 != expected {
            return Err(GainMapError::GridCount {
                period,
                expected,
                found: grids.len(),
            });
        }
        Ok(GainMap { period, grids })
    }

    pub fn single(grid: GainGrid) -> GainMap {
        GainMap {
            period: [1, 1],
            grids: vec![grid],
        }
    }

    pub fn period(&self) -> [u32; 2] {
        self.period
    }

    pub fn grids(&self) -> &[GainGrid] {
        &self.grids
    }

    pub(crate) fn map_grids(mut self, f: impl FnMut(GainGrid) -> GainGrid) -> GainMap {
        self.grids = self.grids.into_iter().map(f).collect();
        self
    }

    pub fn gain_at(&self, x: u32, y: u32, size: Size) -> f32 {
        let [pw, ph] = self.period;
        let grid = &self.grids[((y % ph) * pw + x % pw) as usize];
        grid.gain_at(centre_of_pixel(x, size.w), centre_of_pixel(y, size.h))
    }
}

#[derive(Clone, Debug)]
pub struct Rgb8Pixels {
    pub bytes: Vec<u8>,
    pub channels: u8,
    pub lut: Box<[f32; 256]>,
}

impl Rgb8Pixels {
    pub fn new(bytes: Vec<u8>, channels: u8, lut: [f32; 256]) -> Self {
        assert!(matches!(channels, 1..=4), "rgb8 source has 1 to 4 channels");
        assert_eq!(
            bytes.len() % channels as usize,
            0,
            "rgb8 bytes are whole pixels"
        );
        Self {
            bytes,
            channels,
            lut: Box::new(lut),
        }
    }

    pub(crate) fn linear(&self, [r, g, b, alpha]: [u8; 4]) -> [f32; 4] {
        [
            self.lut[r as usize],
            self.lut[g as usize],
            self.lut[b as usize],
            alpha as f32 / LARGEST_8_BIT_CODE,
        ]
    }

    pub(crate) fn pixels(&self) -> CodePixels<'_> {
        fn whole<const CHANNELS: usize>(bytes: &[u8]) -> &[[u8; CHANNELS]] {
            let (pixels, partial) = bytes.as_chunks();
            assert!(partial.is_empty(), "rgb8 bytes are whole pixels");
            pixels
        }
        match self.channels {
            1 => CodePixels::Grey(whole(&self.bytes)),
            2 => CodePixels::GreyAlpha(whole(&self.bytes)),
            3 => CodePixels::Rgb(whole(&self.bytes)),
            4 => CodePixels::Rgba(whole(&self.bytes)),
            other => panic!("rgb8 source has 1 to 4 channels, not {other}"),
        }
    }

    pub(crate) fn write_rgba_codes(&self, from: usize, row: &mut [[u8; 4]]) {
        fn write<P: CodePixel>(pixels: &[P], row: &mut [[u8; 4]]) {
            for (texel, pixel) in row.iter_mut().zip(pixels) {
                *texel = pixel.rgba();
            }
        }
        let pixels = from..from + row.len();
        match self.pixels() {
            CodePixels::Grey(codes) => write(&codes[pixels], row),
            CodePixels::GreyAlpha(codes) => write(&codes[pixels], row),
            CodePixels::Rgb(codes) => write(&codes[pixels], row),
            CodePixels::Rgba(codes) => write(&codes[pixels], row),
        }
    }
}

const LARGEST_8_BIT_CODE: f32 = u8::MAX as f32;
const LARGEST_16_BIT_CODE: f32 = u16::MAX as f32;

pub(crate) enum CodePixels<'a> {
    Grey(&'a [[u8; 1]]),
    GreyAlpha(&'a [[u8; 2]]),
    Rgb(&'a [[u8; 3]]),
    Rgba(&'a [[u8; 4]]),
}

pub(crate) trait CodePixel: Copy + Sync {
    fn rgba(self) -> [u8; 4];
}

impl CodePixel for [u8; 1] {
    fn rgba(self) -> [u8; 4] {
        let [grey] = self;
        [grey, grey, grey, u8::MAX]
    }
}

impl CodePixel for [u8; 2] {
    fn rgba(self) -> [u8; 4] {
        let [grey, alpha] = self;
        [grey, grey, grey, alpha]
    }
}

impl CodePixel for [u8; 3] {
    fn rgba(self) -> [u8; 4] {
        let [r, g, b] = self;
        [r, g, b, u8::MAX]
    }
}

impl CodePixel for [u8; 4] {
    fn rgba(self) -> [u8; 4] {
        self
    }
}

fn rgba_texels<S: Sync, const CHANNELS: usize>(
    samples: &[S],
    width: usize,
    texel_of: impl Fn(&[S; CHANNELS]) -> [f32; 4] + Sync,
) -> Vec<[f32; 4]> {
    let (pixels, partial) = samples.as_chunks::<CHANNELS>();
    assert!(
        partial.is_empty(),
        "decoded samples are whole pixels of {CHANNELS} channels"
    );
    let mut out = vec![[0.0f32; 4]; pixels.len()];
    fill_rows_in_parallel(&mut out, width, |y, texels| {
        for (texel, pixel) in texels.iter_mut().zip(&pixels[y * width..]) {
            *texel = texel_of(pixel);
        }
    });
    out
}

struct ValueOfEach16BitCode(Vec<f32>);

impl ValueOfEach16BitCode {
    fn decoded_by(transfer: &TransferFn) -> Self {
        let codes = 0..=u16::MAX;
        Self(match transfer {
            TransferFn::Linear => codes.map(|c| c as f32 / LARGEST_16_BIT_CODE).collect(),
            curve => codes
                .map(|c| curve.decode(c as f64 / LARGEST_16_BIT_CODE as f64) as f32)
                .collect(),
        })
    }

    fn of_code(&self, code: u16) -> f32 {
        self.0[code as usize]
    }

    fn of_the_nearest_code_to(&self, encoded: f32) -> f32 {
        self.0[(encoded.clamp(0.0, 1.0) * LARGEST_16_BIT_CODE).round() as usize]
    }
}

fn linear_texels(img: image::DynamicImage, transfer: &TransferFn) -> Vec<[f32; 4]> {
    use image::DynamicImage as D;
    let width = img.width() as usize;
    let values = ValueOfEach16BitCode::decoded_by(transfer);
    let value = |code: u16| values.of_code(code);
    let alpha = |code: u16| code as f32 / LARGEST_16_BIT_CODE;
    match img {
        D::ImageLuma16(i) => rgba_texels(i.as_raw(), width, |&[grey]| {
            let v = value(grey);
            [v, v, v, 1.0]
        }),
        D::ImageLumaA16(i) => rgba_texels(i.as_raw(), width, |&[grey, a]| {
            let v = value(grey);
            [v, v, v, alpha(a)]
        }),
        D::ImageRgb16(i) => rgba_texels(i.as_raw(), width, |&[r, g, b]| {
            [value(r), value(g), value(b), 1.0]
        }),
        D::ImageRgba16(i) => rgba_texels(i.as_raw(), width, |&[r, g, b, a]| {
            [value(r), value(g), value(b), alpha(a)]
        }),
        D::ImageRgb32F(i) => {
            linear_float_texels(i.as_raw(), width, transfer, &values, |&[r, g, b]| {
                [r, g, b, 1.0]
            })
        }
        other => linear_float_texels(
            other.into_rgba32f().as_raw(),
            width,
            transfer,
            &values,
            |rgba: &[f32; 4]| *rgba,
        ),
    }
}

fn linear_float_texels<const CHANNELS: usize>(
    samples: &[f32],
    width: usize,
    transfer: &TransferFn,
    values: &ValueOfEach16BitCode,
    encoded_rgba: impl Fn(&[f32; CHANNELS]) -> [f32; 4] + Sync,
) -> Vec<[f32; 4]> {
    if matches!(transfer, TransferFn::Linear) {
        return rgba_texels(samples, width, encoded_rgba);
    }
    rgba_texels(samples, width, |pixel| {
        let [r, g, b, alpha] = encoded_rgba(pixel);
        let [r, g, b] = [r, g, b].map(|v| values.of_the_nearest_code_to(v));
        [r, g, b, alpha]
    })
}

#[derive(Clone, Debug)]
pub enum SourcePixels {
    Rgb(Vec<[f32; 4]>),
    Rgb8(Rgb8Pixels),
    Mosaic(Mosaic),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LightReference {
    Scene,
    Display,
}

#[derive(Clone, Debug)]
pub struct SourceImage {
    pub id: SourceId,
    pub content_hash: u64,
    pub size: Size,
    pub primaries: Primaries,
    pub pixels: SourcePixels,
    pub lens: Option<Arc<LensInfo>>,
    pub shading: Option<Arc<GainMap>>,
    pub lens_warp: Option<Arc<LensWarp>>,
    pub as_shot: Option<crate::color::Cct>,
    pub camera: Option<Arc<CameraCalibration>>,
    pub(crate) light: LightReference,
    pub(crate) original: Option<Original>,
}

struct ContentHashing(std::thread::JoinHandle<u64>);

impl ContentHashing {
    fn beside_the_decode(bytes: Arc<Vec<u8>>) -> Self {
        Self(std::thread::spawn(move || hash_bytes(&bytes)))
    }

    fn finish(self) -> u64 {
        self.0
            .join()
            .expect("hashing a file's bytes does not panic")
    }
}

impl SourceImage {
    pub const DEFAULT_MAX_MEGAPIXELS: u32 = 64;

    pub fn new(
        id: SourceId,
        content_hash: u64,
        size: Size,
        primaries: Primaries,
        pixels: SourcePixels,
    ) -> Self {
        let light = match pixels {
            SourcePixels::Mosaic(_) => LightReference::Scene,
            SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => LightReference::Display,
        };
        Self {
            id,
            content_hash,
            size,
            primaries,
            pixels,
            light,
            lens: None,
            shading: None,
            lens_warp: None,
            as_shot: None,
            camera: None,
            original: None,
        }
    }

    pub(crate) fn to_working(&self, working: &WorkingSpace) -> Mat3 {
        match &self.pixels {
            SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => {
                rgb_matrix(&self.primaries, &working.primaries)
            }
            SourcePixels::Mosaic(m) => working
                .to_xyz()
                .inverse()
                .expect("a working space's primaries span XYZ")
                .mul(&bradford(Chromaticity::D65, working.primaries.white()))
                .mul(&m.cam_to_xyz),
        }
    }

    pub(crate) fn read_rgba_row(&self, first_x: usize, y: usize, row: &mut [[f32; 4]]) {
        let from = y * self.size.w as usize + first_x;
        match (&self.original, &self.pixels) {
            (Some(Original::FullRes(full_res)), _) => full_res.read_rgba_row(first_x, y, row),
            (_, SourcePixels::Rgb(texels)) => row.copy_from_slice(&texels[from..][..row.len()]),
            (_, SourcePixels::Rgb8(_) | SourcePixels::Mosaic(_)) => {
                panic!("only linear rgb pixels are read as rgba rows")
            }
        }
    }

    pub(crate) fn read_mosaic_row(&self, first_x: usize, y: usize, row: &mut [f32]) {
        let from = y * self.size.w as usize + first_x;
        match (&self.original, &self.pixels) {
            (Some(Original::FullRes(full_res)), _) => full_res.read_mosaic_row(first_x, y, row),
            (_, SourcePixels::Mosaic(m)) => row.copy_from_slice(&m.data[from..][..row.len()]),
            (_, SourcePixels::Rgb(_) | SourcePixels::Rgb8(_)) => {
                panic!("only a mosaic is read as mosaic rows")
            }
        }
    }

    pub(crate) fn bin_factor(&self) -> u32 {
        match &self.original {
            Some(Original::BinnedRaw(o)) => o.bin.max(1),
            Some(Original::QuickBinned { bin }) => (*bin).max(1),
            _ => 1,
        }
    }

    pub(crate) fn cfa_period(&self) -> u32 {
        match &self.pixels {
            SourcePixels::Mosaic(m) => crate::raw::lcm(m.cfa.width, m.cfa.height),
            SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => 1,
        }
    }

    pub fn decode(src: &dyn SourceIo) -> Result<SourceImage, IoError> {
        Self::decode_with_limit(src, Self::DEFAULT_MAX_MEGAPIXELS)
    }

    pub fn decode_with_limit(
        src: &dyn SourceIo,
        max_megapixels: u32,
    ) -> Result<SourceImage, IoError> {
        use image::ImageDecoder;
        let id = src.id();
        let bytes: std::sync::Arc<Vec<u8>> = match src.bytes() {
            Some(b) => b,
            None => {
                let mut v = Vec::new();
                src.read()?.read_to_end(&mut v)?;
                std::sync::Arc::new(v)
            }
        };
        let hashing = ContentHashing::beside_the_decode(bytes.clone());
        if let Some(raw) = crate::raw::read(bytes.clone(), max_megapixels)? {
            drop(bytes);
            return raw.develop(id, || hashing.finish());
        }
        let reader = image::ImageReader::new(Cursor::new(bytes.as_slice()))
            .with_guessed_format()
            .map_err(|e| IoError::Decode(e.to_string()))?;
        let format = reader.format();
        let mut dec = reader
            .into_decoder()
            .map_err(|e| IoError::Decode(e.to_string()))?;
        let (width, height) = dec.dimensions();
        check_megapixels(width, height, max_megapixels)?;
        let icc = dec.icc_profile().ok().flatten();
        let exif_orientation = dec
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img =
            image::DynamicImage::from_decoder(dec).map_err(|e| IoError::Decode(e.to_string()))?;
        drop(bytes);
        crate::orientation::apply_orientation(&mut img, exif_orientation);
        let space = if format == Some(image::ImageFormat::OpenExr) {
            ColorSpace::builtin("linear-srgb").unwrap()
        } else {
            icc.and_then(|b| ColorSpace::from_icc(&b).ok())
                .unwrap_or_else(|| ColorSpace::builtin("srgb").unwrap())
        };
        let size = Size::new(img.width(), img.height());
        let tf = &space.transfer;
        let linear = matches!(tf, TransferFn::Linear);
        let lut8: [f32; 256] = std::array::from_fn(|i| {
            if linear {
                i as f32 / 255.0
            } else {
                tf.decode(i as f64 / 255.0) as f32
            }
        });
        let pixels = match img {
            image::DynamicImage::ImageLuma8(i) => {
                SourcePixels::Rgb8(Rgb8Pixels::new(i.into_raw(), 1, lut8))
            }
            image::DynamicImage::ImageLumaA8(i) => {
                SourcePixels::Rgb8(Rgb8Pixels::new(i.into_raw(), 2, lut8))
            }
            image::DynamicImage::ImageRgb8(i) => {
                SourcePixels::Rgb8(Rgb8Pixels::new(i.into_raw(), 3, lut8))
            }
            image::DynamicImage::ImageRgba8(i) => {
                SourcePixels::Rgb8(Rgb8Pixels::new(i.into_raw(), 4, lut8))
            }
            other => SourcePixels::Rgb(linear_texels(other, tf)),
        };
        Ok(SourceImage::new(
            id,
            hashing.finish(),
            size,
            space.primaries,
            pixels,
        ))
    }
}

#[cfg(test)]
mod saved_record_tests {
    use super::*;
    use crate::edit::{IdError, Instance, InstanceId, RecordError, SourceRef, StackEntry};
    use crate::registry::{DeviceLimits, Registry};

    #[test]
    fn the_megapixel_cap_is_a_strict_limit_that_zero_disables() {
        assert!(!exceeds_megapixels(Size::new(8000, 8000), 64));
        assert!(exceeds_megapixels(Size::new(8001, 8000), 64));
        assert!(!exceeds_megapixels(Size::new(u32::MAX, u32::MAX), 0));
    }

    fn admit(saved: SavedRecord) -> Result<EditRecord, RecordError> {
        saved.into_current(&Registry::new(DeviceLimits::DESKTOP))
    }

    fn tool(id: u64) -> StackEntry {
        StackEntry::Tool(Instance::for_test(
            InstanceId(id),
            crate::tool::ToolId::new("t"),
        ))
    }

    fn load_saved(
        name: &str,
        stack: Vec<StackEntry>,
        next_id: u64,
    ) -> Result<EditRecord, RecordError> {
        let rec = EditRecord::new(SourceRef {
            id: SourceId(name.into()),
            content_hash: 0,
        });
        let mut saved = serde_json::to_value(&rec).unwrap();
        saved["stack"] = serde_json::to_value(&stack).unwrap();
        saved["next_id"] = next_id.into();
        admit(SavedRecord::from_json(&serde_json::to_vec(&saved).unwrap()).unwrap())
    }

    fn saved_with_blob_key(format_version: u32, key: &str) -> (SavedRecord, crate::tool::Blob) {
        let blob = crate::tool::Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::U8(vec![7]),
        };
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("rekey".into()),
            content_hash: 0,
        });
        let r = rec.edit(&Registry::new(DeviceLimits::DESKTOP), |rec| {
            let r = rec.put_blob(blob.clone());
            let StackEntry::Tool(unbaked) = tool(rec.alloc_id().number()) else {
                unreachable!()
            };
            let baked = unbaked.with_saved_params(|p| {
                p.set("bitmap", crate::params::ParamValue::Blob(Some(r.clone())))
            });
            rec.set_stack(vec![StackEntry::Tool(baked)]);
            r
        });
        let saved = String::from_utf8(serde_json::to_vec(&rec).unwrap()).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&saved.replace(&r.0, key)).unwrap();
        json["format_version"] = format_version.into();
        (SavedRecord::from_value(json), blob)
    }

    #[test]
    fn blobs_saved_under_a_format_5_key_are_rekeyed_by_their_content_on_load() {
        let (saved, blob) = saved_with_blob_key(5, "siphash-key-from-format-5");
        let loaded = admit(saved).unwrap();
        let new = blob.content_ref();
        assert_eq!(
            loaded.blobs().iter().map(|(r, _)| r).collect::<Vec<_>>(),
            [&new]
        );
        assert_eq!(
            loaded
                .find(InstanceId(1))
                .unwrap()
                .params()
                .at(param_path!("bitmap")),
            Some(&crate::params::ParamValue::Blob(Some(new)))
        );
    }

    #[test]
    fn a_current_format_blob_key_is_trusted_without_rehashing_the_blob() {
        let (saved, _) = saved_with_blob_key(crate::edit::FORMAT_VERSION, "key-as-saved");
        let loaded = admit(saved).unwrap();
        assert_eq!(
            loaded
                .blobs()
                .iter()
                .map(|(r, _)| r.0.as_str())
                .collect::<Vec<_>>(),
            ["key-as-saved"]
        );
    }

    const PINNED_KEY_OF_A_2X1_U8_BLOB: &str = "b73d8b53df9cce3e";

    #[test]
    fn a_blob_key_is_a_fixed_xxh64_of_its_shape_and_bytes() {
        let blob = crate::tool::Blob {
            width: 2,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::U8(vec![1, 2]),
        };
        assert_eq!(blob.content_ref().0, PINNED_KEY_OF_A_2X1_U8_BLOB);
    }

    #[test]
    fn an_edit_leaves_no_unreferenced_blob_to_save() {
        let blob = |v: u8| crate::tool::Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::U8(vec![v]),
        };
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("orphans".into()),
            content_hash: 0,
        });
        let (used, orphan) = rec.edit(&Registry::new(DeviceLimits::DESKTOP), |rec| {
            let used = rec.put_blob(blob(1));
            let orphan = rec.put_blob(blob(2));
            let StackEntry::Tool(unbaked) = tool(rec.alloc_id().number()) else {
                unreachable!()
            };
            let baked = unbaked.with_saved_params(|p| {
                p.set(
                    "bitmap",
                    crate::params::ParamValue::Blob(Some(used.clone())),
                )
            });
            rec.set_stack(vec![StackEntry::Tool(baked)]);
            (used, orphan)
        });
        assert!(!rec.blobs().contains(&orphan));
        let saved = serde_json::to_value(&rec).unwrap();
        let saved_refs: Vec<&String> = saved["blobs"].as_object().unwrap().keys().collect();
        assert_eq!(saved_refs, [&used.0]);
    }

    #[test]
    #[should_panic(expected = "an edit drops every blob no instance references")]
    fn saving_a_record_that_bypassed_the_edit_guard_with_an_orphan_blob_panics() {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("orphan-saved".into()),
            content_hash: 0,
        });
        let orphan = crate::tool::Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::U8(vec![3]),
        };
        rec.edit_as_an_older_app_saved_it(|rec| rec.put_blob(orphan));
        let _ = serde_json::to_value(&rec);
    }

    #[test]
    fn a_saved_record_with_unique_ids_below_next_id_loads() {
        assert!(load_saved("good", vec![tool(1), tool(2)], 3).is_ok());
    }

    #[test]
    fn a_saved_record_using_an_id_twice_is_a_typed_load_error() {
        let err = load_saved("twice", vec![tool(1), tool(1)], 3).unwrap_err();
        assert!(
            matches!(err, RecordError::Ids(IdError::Duplicate(id)) if id == InstanceId(1)),
            "{err}"
        );
    }

    #[test]
    fn saving_a_record_that_uses_an_id_twice_is_refused() {
        let rec = EditRecord::new(SourceRef {
            id: SourceId("save-twice".into()),
            content_hash: 0,
        });
        let mut rec =
            EditRecord::assembled_for_test(rec.source().clone(), None, vec![tool(1), tool(1)]);
        rec.next_id = 3;
        let err = serde_json::to_vec(&rec).unwrap_err();
        assert!(
            err.to_string().contains("instance id 1 is used twice"),
            "{err}"
        );
    }

    #[test]
    fn a_saved_record_with_an_id_at_or_past_next_id_is_a_typed_load_error() {
        let err = load_saved("past", vec![tool(3)], 3).unwrap_err();
        assert!(
            matches!(
                err,
                RecordError::Ids(IdError::NotBelowNext { next_id: 3, .. })
            ),
            "{err}"
        );
    }
}

#[cfg(test)]
mod rgb8_tests {
    use super::*;

    fn linear_lut() -> [f32; 256] {
        std::array::from_fn(|i| i as f32 / 255.0)
    }

    #[test]
    fn a_region_of_8_bit_pixels_keeps_its_codes_whatever_the_channels() {
        let bytes: Vec<u8> = (0..24).collect();
        type CodesOfPixel = fn(u8) -> [u8; 4];
        let expected: [(u8, CodesOfPixel); 4] = [
            (1, |i| [i, i, i, 255]),
            (2, |i| [2 * i, 2 * i, 2 * i, 2 * i + 1]),
            (3, |i| [3 * i, 3 * i + 1, 3 * i + 2, 255]),
            (4, |i| [4 * i, 4 * i + 1, 4 * i + 2, 4 * i + 3]),
        ];
        for (channels, codes_of_pixel) in expected {
            let pixels = Rgb8Pixels::new(bytes.clone(), channels, linear_lut());
            let mut codes = [[0; 4]; 4];
            let (first_row, second_row) = codes.split_at_mut(2);
            pixels.write_rgba_codes(1, first_row);
            pixels.write_rgba_codes(4, second_row);
            assert_eq!(
                codes,
                [1, 2, 4, 5].map(codes_of_pixel),
                "{channels} channels"
            );
        }
    }

    #[test]
    fn only_colour_codes_go_through_the_transfer_table() {
        let halved = std::array::from_fn(|i| i as f32 / 510.0);
        let pixels = Rgb8Pixels::new(vec![0; 4], 4, halved);
        assert_eq!(pixels.linear([0, 51, 255, 255]), [0.0, 0.1, 0.5, 1.0]);
    }

    #[test]
    fn deep_images_decode_every_channel_layout_row_by_row() {
        use image::DynamicImage as D;
        let (w, h) = (3u32, 2u32);
        let codes = |channels: u32| -> Vec<u16> {
            (0..w * h * channels).map(|i| (i * 2711) as u16).collect()
        };
        let floats = |channels: u32| -> Vec<f32> {
            codes(channels)
                .iter()
                .map(|c| *c as f32 / 65535.0)
                .collect()
        };
        let images = [
            (
                1,
                D::ImageLuma16(image::ImageBuffer::from_raw(w, h, codes(1)).unwrap()),
            ),
            (
                2,
                D::ImageLumaA16(image::ImageBuffer::from_raw(w, h, codes(2)).unwrap()),
            ),
            (
                3,
                D::ImageRgb16(image::ImageBuffer::from_raw(w, h, codes(3)).unwrap()),
            ),
            (
                4,
                D::ImageRgba16(image::ImageBuffer::from_raw(w, h, codes(4)).unwrap()),
            ),
            (
                3,
                D::ImageRgb32F(image::ImageBuffer::from_raw(w, h, floats(3)).unwrap()),
            ),
            (
                4,
                D::ImageRgba32F(image::ImageBuffer::from_raw(w, h, floats(4)).unwrap()),
            ),
        ];
        let srgb = ColorSpace::builtin("srgb").unwrap().transfer;
        for (channels, img) in images {
            for transfer in [&TransferFn::Linear, &srgb] {
                let value = |code: u16| transfer.decode(code as f64 / 65535.0) as f32;
                let alpha = |code: u16| code as f32 / 65535.0;
                let expected: Vec<[f32; 4]> = codes(channels)
                    .chunks(channels as usize)
                    .map(|p| match *p {
                        [v] => [value(v), value(v), value(v), 1.0],
                        [v, a] => [value(v), value(v), value(v), alpha(a)],
                        [r, g, b] => [value(r), value(g), value(b), 1.0],
                        [r, g, b, a] => [value(r), value(g), value(b), alpha(a)],
                        _ => unreachable!("an image has 1 to 4 channels"),
                    })
                    .collect();
                assert_eq!(
                    linear_texels(img.clone(), transfer),
                    expected,
                    "{:?} {transfer:?}",
                    img.color()
                );
            }
        }
    }

    #[test]
    fn an_8_bit_png_decodes_to_compact_rgb8_pixels() {
        let img = image::RgbImage::from_raw(2, 1, vec![255, 0, 0, 0, 128, 255]).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let src = MemorySource {
            id: SourceId("png".into()),
            bytes: std::sync::Arc::new(png),
        };
        let decoded = SourceImage::decode(&src).unwrap();
        let SourcePixels::Rgb8(rgb8) = &decoded.pixels else {
            panic!("an 8-bit PNG decodes to rgb8 pixels");
        };
        assert_eq!(rgb8.channels, 3);
        assert_eq!(rgb8.bytes, vec![255, 0, 0, 0, 128, 255]);
        assert_eq!(decoded.size, Size::new(2, 1));
    }
}

#[cfg(test)]
mod gain_map_tests {
    use super::*;

    fn flat(points: [u32; 2]) -> GainGrid {
        GainGrid::new(
            points,
            [0.0, 0.0],
            [1.0, 1.0],
            vec![1.0; (points[0] * points[1]) as usize],
        )
        .unwrap()
    }

    #[test]
    fn gain_rows_equal_the_gain_read_at_each_pixel() {
        let size = Size::new(37, 23);
        let grid = |seed: f32| {
            let gains = (0..5 * 4).map(|i| 1.0 + seed * (i as f32).sin().abs());
            GainGrid::new([5, 4], [0.05, 0.1], [0.2, 0.3], gains.collect()).unwrap()
        };
        let map = GainMap::new([3, 2], (0..6).map(|i| grid(i as f32 * 0.3)).collect()).unwrap();
        let rows = GainRows::of(Arc::new(map.clone()), size);
        for xs in [0..37, 5..36, 7..8] {
            for y in 0..23 {
                let mut gains = vec![0.0; xs.len()];
                rows.fill(xs.start, y, &mut gains);
                let one_by_one: Vec<f32> = (xs.clone())
                    .map(|x| map.gain_at(x as u32, y as u32, size))
                    .collect();
                assert_eq!(gains, one_by_one, "row {y} of {xs:?}");
            }
        }
    }

    #[test]
    fn a_gain_map_holds_one_grid_per_cell_of_a_nonempty_period() {
        assert_eq!(
            GainMap::new([0, 1], vec![]),
            Err(GainMapError::EmptyPeriod([0, 1]))
        );
        assert_eq!(
            GainMap::new([2, 2], vec![flat([1, 1]); 3]),
            Err(GainMapError::GridCount {
                period: [2, 2],
                expected: 4,
                found: 3
            })
        );
        assert_eq!(
            GainMap::new([2, 1], vec![flat([1, 1]); 2])
                .unwrap()
                .grids()
                .len(),
            2
        );
    }

    #[test]
    fn a_gain_grid_holds_one_gain_per_point() {
        assert_eq!(
            GainGrid::new([2, 0], [0.0; 2], [1.0; 2], vec![]),
            Err(GainMapError::EmptyGrid([2, 0]))
        );
        assert_eq!(
            GainGrid::new([2, 2], [0.0; 2], [1.0; 2], vec![1.0; 3]),
            Err(GainMapError::GainCount {
                points: [2, 2],
                expected: 4,
                found: 3
            })
        );
    }
}

#[cfg(test)]
mod focal_tests {
    use super::*;

    #[test]
    fn a_focal_length_counts_in_sensor_diagonals_only_when_both_numbers_are_real() {
        let of = |focal_length, crop_factor| {
            focal_per_sensor_diagonal(Some(&LensInfo {
                focal_length,
                crop_factor,
                ..LensInfo::default()
            }))
        };
        assert_eq!(of(Some(FULL_FRAME_DIAGONAL_MM), Some(1.0)), 1.0);
        assert_eq!(of(Some(FULL_FRAME_DIAGONAL_MM), Some(2.0)), 2.0);
        assert_eq!(
            of(Some(f32::MAX), Some(1.0)),
            LARGEST_FOCAL_PER_SENSOR_DIAGONAL
        );
        assert_eq!(focal_per_sensor_diagonal(None), 0.0);
        for unreal in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            assert_eq!(of(unreal, Some(1.0)), 0.0, "{unreal:?} mm");
            assert_eq!(of(Some(50.0), unreal), 0.0, "a crop factor of {unreal:?}");
        }
    }
}
