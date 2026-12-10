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
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError>;
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError>;
}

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
}

#[derive(Clone, Debug)]
pub struct Mosaic {
    pub cfa: Cfa,
    pub data: Vec<f32>,
    pub wb: [f32; 3],
    pub cam_to_xyz: Mat3,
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

#[derive(Clone, Debug, PartialEq)]
pub struct GainMap {
    pub period: [u32; 2],
    pub grids: Vec<GainGrid>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GainGrid {
    pub points: [u32; 2],
    pub origin: [f32; 2],
    pub spacing: [f32; 2],
    pub gains: Vec<f32>,
}

impl GainGrid {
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
    pub fn gain_at(&self, x: u32, y: u32, size: Size) -> f32 {
        let [pw, ph] = self.period.map(|p| p.max(1));
        let grid = &self.grids[((y % ph) * pw + x % pw) as usize];
        grid.gain_at(
            (x as f32 + 0.5) / size.w.max(1) as f32,
            (y as f32 + 0.5) / size.h.max(1) as f32,
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensWarp {
    pub(crate) centre: [f32; 2],
    pub(crate) captured_over_corrected_radius: [Vec<f32>; 3],
}

impl LensWarp {
    pub(crate) fn ratio(&self, plane: usize, r: f32) -> f32 {
        let Some(t) = self.captured_over_corrected_radius.get(plane) else {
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

    pub(crate) fn max_radius(&self, size: [f32; 2]) -> f32 {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let mx = c[0].max(size[0] - c[0]);
        let my = c[1].max(size[1] - c[1]);
        (mx * mx + my * my).sqrt()
    }

    pub(crate) fn source(&self, plane: usize, size: [f32; 2], p: [f32; 2]) -> [f32; 2] {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let d = [p[0] - c[0], p[1] - c[1]];
        let m = self.max_radius(size).max(f32::MIN_POSITIVE);
        let k = self.ratio(plane, (d[0] * d[0] + d[1] * d[1]).sqrt() / m);
        [c[0] + d[0] * k, c[1] + d[1] * k]
    }

    pub fn covers(&self, size: [f32; 2], p: [f32; 2]) -> bool {
        let q = self.source(1, size, p);
        q[0] >= 0.0 && q[1] >= 0.0 && q[0] <= size[0] && q[1] <= size[1]
    }
}

#[cfg(feature = "test-util")]
#[doc(hidden)]
impl LensWarp {
    pub fn for_tests(centre: [f32; 2], ratios: [Vec<f32>; 3]) -> Self {
        Self {
            centre,
            captured_over_corrected_radius: ratios,
        }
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
    pub lens: Option<Arc<LensInfo>>,
    pub shading: Option<Arc<GainMap>>,
    pub lens_warp: Option<Arc<LensWarp>>,
    pub as_shot: Option<crate::color::Cct>,
    pub(crate) original: Option<Original>,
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

    pub(crate) fn proxy_bin_factor(&self) -> u32 {
        match &self.original {
            Some(Original::Proxy(o)) => o.bin.max(1),
            Some(Original::QuickProxy { bin }) => (*bin).max(1),
            _ => 1,
        }
    }

    pub(crate) fn scale_for_full_res_source_px(&self, render_scale: f32) -> f32 {
        render_scale / self.proxy_bin_factor() as f32
    }

    pub(crate) fn cfa_period(&self) -> u32 {
        match &self.pixels {
            SourcePixels::Mosaic(m) => crate::raw::lcm(m.cfa.width, m.cfa.height),
            SourcePixels::Rgb(_) => 1,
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
        let content_hash = hash_bytes(&bytes);
        let raw_first_since_the_image_crate_misreads_tiff_based_raws_as_their_thumbnail =
            crate::raw::decode_with_limit(id.clone(), content_hash, bytes.clone(), max_megapixels)?;
        if let Some(img) = raw_first_since_the_image_crate_misreads_tiff_based_raws_as_their_thumbnail {
            return Ok(img);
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
        let exif_rotation_phone_jpegs_store = dec
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img =
            image::DynamicImage::from_decoder(dec).map_err(|e| IoError::Decode(e.to_string()))?;
        img.apply_orientation(exif_rotation_phone_jpegs_store);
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
