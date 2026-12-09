//! Where sources come from (`SourceIo`) and where edit records live (`EditStore`).
//! Desktop uses paths and sidecars; Android uses content URIs and an app catalog.

use crate::color::{ColorSpace, Primaries, TransferFn};
use crate::edit::{EditRecord, SourceId};
use crate::geom::{Mat3, Size};
use crate::raw::Original;
use crate::util::hash_bytes;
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

/// Rejects images over `max_megapixels` before their pixels are decoded.
/// `max_megapixels == 0` disables the limit.
pub(crate) fn check_megapixels(
    width: u32,
    height: u32,
    max_megapixels: u32,
) -> Result<(), IoError> {
    if max_megapixels > 0 && width as u64 * height as u64 > max_megapixels as u64 * 1_000_000 {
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
    /// Stable identity: canonical path, content URI, …
    fn id(&self) -> SourceId;
    fn read(&self) -> Result<Box<dyn ReadSeek>, IoError>;
    /// The whole source when it is already in memory, so decoding can reuse the bytes
    /// instead of reading them into a second buffer. An owned `Arc<Vec<u8>>` so the raw
    /// decoder can borrow it without copying.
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

/// Shared bytes behind a `Cursor`, so reading them doesn't copy the buffer.
struct SharedBytes(std::sync::Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// In-memory source (tests, Android bytes handed over from a content resolver).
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
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError>;
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError>;
}

/// `<source path>.prism.json` next to the original (desktop, or Android with folder access).
pub struct SidecarStore;

impl SidecarStore {
    pub fn path_for(id: &SourceId) -> PathBuf {
        PathBuf::from(format!("{}.prism.json", id.0))
    }
}

impl EditStore for SidecarStore {
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        load_json(&Self::path_for(id))
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        save_json(&Self::path_for(id), rec)
    }
}

/// App-private catalog directory, one JSON file per source (Android without folder access).
pub struct CatalogStore {
    pub dir: PathBuf,
}

impl CatalogStore {
    pub fn path_for(&self, id: &SourceId) -> PathBuf {
        self.dir
            .join(format!("{:016x}.json", hash_bytes(id.0.as_bytes())))
    }
}

impl EditStore for CatalogStore {
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        load_json(&self.path_for(id))
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        std::fs::create_dir_all(&self.dir)?;
        save_json(&self.path_for(id), rec)
    }
}

fn load_json(p: &Path) -> Result<Option<EditRecord>, IoError> {
    match std::fs::read(p) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save_json(p: &Path, rec: &EditRecord) -> Result<(), IoError> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(rec)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Color filter array: a repeating `width` × `height` pattern (up to 8×8) of photosite
/// colors, 0 = R, 1 = G, 2 = B, row-major. Bayer is 2×2, X-Trans 6×6.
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

    /// Bayer pattern from a name like "RGGB".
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
}

/// Raw sensor data, already black-subtracted and normalized so white = 1.0.
#[derive(Clone, Debug)]
pub struct Mosaic {
    pub cfa: Cfa,
    pub data: Vec<f32>,
    /// As-shot white balance multipliers (applied by the core before demosaic).
    pub wb: [f32; 3],
    /// Camera RGB (white-balanced) → XYZ (D65).
    pub cam_to_xyz: Mat3,
}

/// How the photo was taken, as far as the file says. Filled by the raw decoder; tools read
/// it through [`crate::tool::Ctx::lens`] (e.g. to look up a lens correction profile).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LensInfo {
    pub camera_make: String,
    pub camera_model: String,
    /// Empty when the file does not name the lens (e.g. most fixed-lens cameras).
    pub lens_make: String,
    pub lens_model: String,
    /// Actual (not 35 mm equivalent) focal length in mm.
    pub focal_length: Option<f32>,
    pub f_number: Option<f32>,
    /// Sensor diagonal crop factor relative to 35 mm film, when the file implies it
    /// (from its 35 mm equivalent focal length).
    pub crop_factor: Option<f32>,
}

/// Flat-field (lens shading) gains carried by the file, e.g. a DNG `GainMap` opcode.
/// Every embedded format converts into this: smooth grids of multipliers over the source
/// frame (after the decoder's crop and orientation). A photosite's corrected value is its
/// value times the bilinearly interpolated gain of the grid for its position in the
/// repeating `period` pattern (see [`GainMap::gain_at`]).
#[derive(Clone, Debug, PartialEq)]
pub struct GainMap {
    /// Width and height of the photosite pattern the grids repeat over: `[1, 1]` is one grid
    /// for every photosite, `[2, 2]` one grid per Bayer site (R, G, G, B can differ).
    pub period: [u32; 2],
    /// One grid per pattern position, row-major (`y * period[0] + x`), where position
    /// `(x % period[0], y % period[1])` of source pixel `(x, y)` picks the grid.
    pub grids: Vec<GainGrid>,
}

/// One grid of gains. Positions are fractions of the source frame's width and height,
/// measured at pixel centres: pixel `(x, y)` of a `w × h` frame is at
/// `((x + 0.5) / w, (y + 0.5) / h)`. Gains outside the grid repeat its edge values.
#[derive(Clone, Debug, PartialEq)]
pub struct GainGrid {
    /// Grid points per row and per column: `[columns, rows]`, each at least 1.
    pub points: [u32; 2],
    /// Position of the first (top-left) point.
    pub origin: [f32; 2],
    /// Distance between neighbouring points (positive).
    pub spacing: [f32; 2],
    /// `points[0] * points[1]` gains, row-major.
    pub gains: Vec<f32>,
}

impl GainGrid {
    /// The bilinearly interpolated gain at frame position `(u, v)` (fractions of the frame).
    pub fn gain_at(&self, u: f32, v: f32) -> f32 {
        let [nx, ny] = self.points.map(|n| n.max(1) as usize);
        let axis = |p: f32, o: f32, s: f32, n: usize| {
            let t = ((p - o) / s).clamp(0.0, (n - 1) as f32);
            let i = (t.floor() as usize).min(n.saturating_sub(2));
            (i, (i + 1).min(n - 1), t - i as f32)
        };
        let (x0, x1, fx) = axis(u, self.origin[0], self.spacing[0], nx);
        let (y0, y1, fy) = axis(v, self.origin[1], self.spacing[1], ny);
        let g = |x: usize, y: usize| self.gains[y * nx + x];
        let top = g(x0, y0) + (g(x1, y0) - g(x0, y0)) * fx;
        let bottom = g(x0, y1) + (g(x1, y1) - g(x0, y1)) * fx;
        top + (bottom - top) * fy
    }
}

impl GainMap {
    /// The gain of source pixel `(x, y)` in a frame of `size` pixels.
    pub fn gain_at(&self, x: u32, y: u32, size: Size) -> f32 {
        let [pw, ph] = self.period.map(|p| p.max(1));
        let grid = &self.grids[((y % ph) * pw + x % pw) as usize];
        grid.gain_at(
            (x as f32 + 0.5) / size.w.max(1) as f32,
            (y as f32 + 0.5) / size.h.max(1) as f32,
        )
    }
}

/// Radial lens distortion and lateral chromatic aberration carried by the file (a DNG warp
/// opcode, or a manufacturer table: Sony ARW, Fujifilm RAF). Every embedded format converts
/// into this: per colour plane, how far from the optical centre the captured image holds
/// what belongs at each position of the corrected image. The core applies it while
/// developing the photo (see [`crate::tool::Callbacks::lens_warp`]); positions in the
/// developed (corrected) frame map to the captured frame with [`LensWarp::source`].
///
/// Radii are measured in pixels (the same scale on both axes) from `centre`, normalised so
/// that 1 is the farthest frame corner.
#[derive(Clone, Debug, PartialEq)]
pub struct LensWarp {
    /// Optical centre, as fractions of the frame's width and height.
    pub(crate) centre: [f32; 2],
    /// Per plane (R, G, B): captured radius / corrected radius, at equally spaced corrected
    /// radii from 0 to 1 (at least two samples each, linearly interpolated). Green carries
    /// the distortion; red and blue also carry their lateral chromatic aberration.
    pub(crate) ratios: [Vec<f32>; 3],
}

impl LensWarp {
    /// The optical centre, as fractions of the frame's width and height.
    pub fn centre(&self) -> [f32; 2] {
        self.centre
    }

    /// Per plane (R, G, B): captured radius / corrected radius, at equally spaced corrected
    /// radii from 0 to 1 (see [`Self::source`] for how they are read).
    pub fn ratios(&self) -> &[Vec<f32>; 3] {
        &self.ratios
    }

    /// Plane `plane`'s ratio at corrected radius `r` (clamped to 0..1); 1 for planes past
    /// blue.
    pub(crate) fn ratio(&self, plane: usize, r: f32) -> f32 {
        let Some(t) = self.ratios.get(plane) else {
            return 1.0;
        };
        let n = t.len();
        if n < 2 {
            return t.first().copied().unwrap_or(1.0);
        }
        let x = r.clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (x.floor() as usize).min(n - 2);
        t[i] + (t[i + 1] - t[i]) * (x - i as f32)
    }

    /// Distance from the centre to the farthest corner of a `size` frame (the radius
    /// normalisation), in `size`'s units.
    pub(crate) fn max_radius(&self, size: [f32; 2]) -> f32 {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let mx = c[0].max(size[0] - c[0]);
        let my = c[1].max(size[1] - c[1]);
        (mx * mx + my * my).sqrt()
    }

    /// Where plane `plane` of corrected position `p` was captured, in a frame of `size`
    /// (any unit, the same for `p`, `size` and the result).
    pub(crate) fn source(&self, plane: usize, size: [f32; 2], p: [f32; 2]) -> [f32; 2] {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let d = [p[0] - c[0], p[1] - c[1]];
        let m = self.max_radius(size).max(f32::MIN_POSITIVE);
        let k = self.ratio(plane, (d[0] * d[0] + d[1] * d[1]).sqrt() / m);
        [c[0] + d[0] * k, c[1] + d[1] * k]
    }

    /// Whether corrected position `p` of a `size` frame shows captured image: its green
    /// plane (the distortion) maps inside the frame, `0 ≤ q ≤ size`, the develop shader's
    /// own test. Positions that do not are left blank by the develop (opaque white, like
    /// Geometry); red and blue only shift by their chromatic aberration and repeat the frame
    /// edge instead.
    pub fn covers(&self, size: [f32; 2], p: [f32; 2]) -> bool {
        let q = self.source(1, size, p);
        q[0] >= 0.0 && q[1] >= 0.0 && q[0] <= size[0] && q[1] <= size[1]
    }
}

/// Test-only access to a [`LensWarp`]'s model (the `test-util` feature): other crates'
/// tests build synthetic warps and check decoded ones.
#[cfg(feature = "test-util")]
#[doc(hidden)]
impl LensWarp {
    pub fn for_tests(centre: [f32; 2], ratios: [Vec<f32>; 3]) -> Self {
        Self { centre, ratios }
    }
    pub fn test_centre(&self) -> [f32; 2] {
        self.centre
    }
    pub fn test_ratio(&self, plane: usize, r: f32) -> f32 {
        self.ratio(plane, r)
    }
    pub fn test_max_radius(&self, size: [f32; 2]) -> f32 {
        self.max_radius(size)
    }
    pub fn test_source(&self, plane: usize, size: [f32; 2], p: [f32; 2]) -> [f32; 2] {
        self.source(plane, size, p)
    }
}

#[derive(Clone, Debug)]
pub enum SourcePixels {
    /// Linear RGBA in `SourceImage::primaries`.
    Rgb(Vec<[f32; 4]>),
    Mosaic(Mosaic),
}

#[derive(Clone, Debug)]
pub struct SourceImage {
    pub id: SourceId,
    pub content_hash: u64,
    pub size: Size,
    pub primaries: Primaries,
    pub pixels: SourcePixels,
    /// Camera and lens, when the decoder knows them (camera raw files).
    pub lens: Option<Arc<LensInfo>>,
    /// Lens shading gains embedded in the file: DNG `GainMap` and `FixVignetteRadial`
    /// opcodes, or a radial table from a manufacturer makernote (Sony ARW, Fujifilm RAF,
    /// Olympus ORF). Not applied by
    /// the core: a correction tool reads them through [`crate::tool::Ctx::shading`].
    pub shading: Option<Arc<GainMap>>,
    /// Distortion and lateral chromatic aberration embedded in the file. Applied by the
    /// core's develop when a raw block tool turns it on ([`crate::tool::Callbacks::lens_warp`]).
    pub lens_warp: Option<Arc<LensWarp>>,
    /// The camera's as-shot white (camera raw files whose develop applies the as-shot
    /// multipliers): the scene light the develop maps to the working white. Tools read it
    /// through [`crate::tool::Ctx::as_shot`], shaders as `core_as_shot()`.
    pub as_shot: Option<crate::color::Cct>,
    /// Set for the two sources of an over-cap raw (its editing proxy and its full-res
    /// export decode); `None` when `pixels` is the whole source.
    pub(crate) original: Option<Original>,
}

impl SourceImage {
    /// The default megapixel limit of `decode` and the engine: larger raw files open as a
    /// reduced-size proxy, other larger images are rejected.
    pub const DEFAULT_MAX_MEGAPIXELS: u32 = 64;

    /// A source from already decoded pixels (custom decoders, tests), ready for
    /// `Engine::add_source`. `content_hash` identifies the pixel content: it keys the
    /// engine's caches and is stored in edit records.
    pub fn new(
        id: SourceId,
        content_hash: u64,
        size: Size,
        primaries: Primaries,
        pixels: SourcePixels,
    ) -> Self {
        Self {
            id,
            content_hash,
            size,
            primaries,
            pixels,
            lens: None,
            shading: None,
            lens_warp: None,
            as_shot: None,
            original: None,
        }
    }

    /// The proxy binning factor (`1` for non-proxied sources). Source-pixel quantities
    /// (e.g. a sharpen radius in `Unit::SourcePixels`) are expressed in full-resolution
    /// pixels, so the engine scales them by the render scale divided by this factor.
    pub(crate) fn bin(&self) -> u32 {
        match &self.original {
            Some(Original::Proxy(o)) => o.bin.max(1),
            Some(Original::QuickProxy { bin }) => (*bin).max(1),
            _ => 1,
        }
    }

    /// The CFA period that must divide any valid bin factor (`1` for non-mosaic sources).
    pub(crate) fn cfa_period(&self) -> u32 {
        match &self.pixels {
            SourcePixels::Mosaic(m) => crate::raw::lcm(m.cfa.width, m.cfa.height),
            SourcePixels::Rgb(_) => 1,
        }
    }

    /// Decodes camera raw files (via `rawler`), then PNG / JPEG / TIFF / EXR. Embedded ICC profiles are honored; untagged
    /// integer files are assumed sRGB, EXR is assumed linear Rec.709. Over
    /// `DEFAULT_MAX_MEGAPIXELS`, raw files open as a binned proxy (see `crate::raw`) and
    /// other images are rejected before their pixels are decoded.
    pub fn decode(src: &dyn SourceIo) -> Result<SourceImage, IoError> {
        Self::decode_with_limit(src, Self::DEFAULT_MAX_MEGAPIXELS)
    }

    /// `decode` with an explicit megapixel limit (`0` disables it).
    pub fn decode_with_limit(
        src: &dyn SourceIo,
        max_megapixels: u32,
    ) -> Result<SourceImage, IoError> {
        use image::ImageDecoder;
        let id = src.id();
        // In-memory sources hand over their bytes; paths are read once into a Vec.
        let bytes: std::sync::Arc<Vec<u8>> = match src.bytes() {
            Some(b) => b,
            None => {
                let mut v = Vec::new();
                src.read()?.read_to_end(&mut v)?;
                std::sync::Arc::new(v)
            }
        };
        let content_hash = hash_bytes(&bytes);
        // Camera raw first: many raw formats are TIFF containers the image crate would
        // misread (e.g. as the embedded thumbnail).
        let raw =
            crate::raw::decode_with_limit(id.clone(), content_hash, bytes.clone(), max_megapixels)?;
        if let Some(img) = raw {
            return Ok(img);
        }
        let reader = image::ImageReader::new(Cursor::new(bytes.as_slice()))
            .with_guessed_format()
            .map_err(|e| IoError::Decode(e.to_string()))?;
        let format = reader.format();
        let mut dec = reader
            .into_decoder()
            .map_err(|e| IoError::Decode(e.to_string()))?;
        // Dimensions are known from the header: enforce the cap before allocating pixels.
        let (width, height) = dec.dimensions();
        check_megapixels(width, height, max_megapixels)?;
        let icc = dec.icc_profile().ok().flatten();
        // Phone JPEGs store their rotation in EXIF; apply it so the photo is upright.
        let orientation = dec
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img =
            image::DynamicImage::from_decoder(dec).map_err(|e| IoError::Decode(e.to_string()))?;
        img.apply_orientation(orientation);
        let space = if format == Some(image::ImageFormat::OpenExr) {
            ColorSpace::builtin("linear-srgb").unwrap()
        } else {
            icc.and_then(|b| ColorSpace::from_icc(&b).ok())
                .unwrap_or_else(|| ColorSpace::builtin("srgb").unwrap())
        };
        let size = Size::new(img.width(), img.height());
        let tf = &space.transfer;
        let lut: Option<Vec<f32>> = (!matches!(tf, TransferFn::Linear)).then(|| {
            (0..=65535)
                .map(|i| tf.decode(i as f64 / 65535.0) as f32)
                .collect()
        });
        let decode = |v: f32| match &lut {
            Some(l) => l[(v.clamp(0.0, 1.0) * 65535.0).round() as usize],
            None => v,
        };
        // Convert the decoded buffer straight into linear RGBA f32. Matching the concrete
        // pixel formats avoids `to_rgba32f()`, which would allocate a second full image.
        let px = (size.w * size.h) as usize;
        let mut data: Vec<[f32; 4]> = Vec::with_capacity(px);
        let u8v = |v: u8| decode(v as f32 / 255.0);
        let u16v = |v: u16| decode(v as f32 / 65535.0);
        match img {
            image::DynamicImage::ImageLuma8(i) => data.extend(i.pixels().map(|p| {
                let v = u8v(p[0]);
                [v, v, v, 1.0]
            })),
            image::DynamicImage::ImageLumaA8(i) => data.extend(i.pixels().map(|p| {
                let v = u8v(p[0]);
                [v, v, v, p[1] as f32 / 255.0]
            })),
            image::DynamicImage::ImageRgb8(i) => {
                data.extend(i.pixels().map(|p| [u8v(p[0]), u8v(p[1]), u8v(p[2]), 1.0]))
            }
            image::DynamicImage::ImageRgba8(i) => data.extend(
                i.pixels()
                    .map(|p| [u8v(p[0]), u8v(p[1]), u8v(p[2]), p[3] as f32 / 255.0]),
            ),
            image::DynamicImage::ImageLuma16(i) => data.extend(i.pixels().map(|p| {
                let v = u16v(p[0]);
                [v, v, v, 1.0]
            })),
            image::DynamicImage::ImageLumaA16(i) => data.extend(i.pixels().map(|p| {
                let v = u16v(p[0]);
                [v, v, v, p[1] as f32 / 65535.0]
            })),
            image::DynamicImage::ImageRgb16(i) => data.extend(
                i.pixels()
                    .map(|p| [u16v(p[0]), u16v(p[1]), u16v(p[2]), 1.0]),
            ),
            image::DynamicImage::ImageRgba16(i) => data.extend(
                i.pixels()
                    .map(|p| [u16v(p[0]), u16v(p[1]), u16v(p[2]), p[3] as f32 / 65535.0]),
            ),
            image::DynamicImage::ImageRgb32F(i) => data.extend(
                i.pixels()
                    .map(|p| [decode(p[0]), decode(p[1]), decode(p[2]), 1.0]),
            ),
            image::DynamicImage::ImageRgba32F(i) => data.extend(
                i.pixels()
                    .map(|p| [decode(p[0]), decode(p[1]), decode(p[2]), p[3]]),
            ),
            other => {
                let rgba = other.into_rgba32f();
                data.extend(
                    rgba.pixels()
                        .map(|p| [decode(p[0]), decode(p[1]), decode(p[2]), p[3]]),
                );
            }
        }
        Ok(SourceImage::new(
            id,
            content_hash,
            size,
            space.primaries,
            SourcePixels::Rgb(data),
        ))
    }
}
