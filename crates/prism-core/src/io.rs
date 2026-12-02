//! Where sources come from (`SourceIo`) and where edit records live (`EditStore`).
//! Desktop uses paths and sidecars; Android uses content URIs and an app catalog.

use crate::color::{ColorSpace, Primaries, TransferFn};
use crate::edit::{EditRecord, SourceId};
use crate::geom::{Mat3, Size};
use crate::raw::Original;
use crate::util::hash_bytes;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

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
