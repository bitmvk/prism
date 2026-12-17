use crate::color::{ColorSpace, Primaries, TransferFn};
use crate::edit::{EditRecord, SavedRecord, SourceId};
use crate::geom::{Mat3, Size};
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

pub(crate) fn check_megapixels(
    width: u32,
    height: u32,
    max_megapixels: u32,
) -> Result<(), IoError> {
    if max_megapixels > 0 && width as u64 * height as u64 > max_megapixels as u64 * PX_PER_MEGAPIXEL
    {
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
    pub fn path_for(&self, id: &SourceId) -> PathBuf {
        self.dir
            .join(format!("{:016x}.json", hash_bytes(id.0.as_bytes())))
    }
}

impl EditStore for CatalogStore {
    fn load(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        load_json(&self.path_for(id))
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        std::fs::create_dir_all(&self.dir)?;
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
            *g *= other.gain_at(ox + sx * x, oy + sy * y);
        }
        self
    }

    pub fn gain_at(&self, u: f32, v: f32) -> f32 {
        let [nx, ny] = self.points.map(|n| n as usize);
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
        grid.gain_at(
            (x as f32 + 0.5) / size.w.max(1) as f32,
            (y as f32 + 0.5) / size.h.max(1) as f32,
        )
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
        assert!(
            matches!(channels, 1 | 2 | 3 | 4),
            "rgb8 source has 1 to 4 channels"
        );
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

    pub(crate) fn pixel_at(&self, index: usize) -> [f32; 4] {
        let at = index * self.channels as usize;
        match self.channels {
            1 => {
                let v = self.lut[self.bytes[at] as usize];
                [v, v, v, 1.0]
            }
            2 => {
                let v = self.lut[self.bytes[at] as usize];
                [v, v, v, self.bytes[at + 1] as f32 / 255.0]
            }
            3 => [
                self.lut[self.bytes[at] as usize],
                self.lut[self.bytes[at + 1] as usize],
                self.lut[self.bytes[at + 2] as usize],
                1.0,
            ],
            _ => [
                self.lut[self.bytes[at] as usize],
                self.lut[self.bytes[at + 1] as usize],
                self.lut[self.bytes[at + 2] as usize],
                self.bytes[at + 3] as f32 / 255.0,
            ],
        }
    }

    pub(crate) fn texels_region(
        &self,
        width: usize,
        xs: std::ops::Range<usize>,
        ys: std::ops::Range<usize>,
    ) -> Vec<[f32; 4]> {
        let mut out = Vec::with_capacity((xs.end - xs.start) * (ys.end - ys.start));
        for y in ys {
            for x in xs.clone() {
                out.push(self.pixel_at(y * width + x));
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub enum SourcePixels {
    Rgb(Vec<[f32; 4]>),
    Rgb8(Rgb8Pixels),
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

const CONTENT_HASH_SET_ONCE_HASHED: u64 = 0;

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
        let (content_hash, raw) = std::thread::scope(|s| {
            let hashing = s.spawn(|| hash_bytes(&bytes));
            let raw = crate::raw::decode_with_limit(
                id.clone(),
                CONTENT_HASH_SET_ONCE_HASHED,
                bytes.clone(),
                max_megapixels,
            );
            let hash = hashing
                .join()
                .expect("hashing a file's bytes does not panic");
            (hash, raw)
        });
        if let Some(mut img) = raw? {
            img.content_hash = content_hash;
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
        let exif_orientation = dec
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img =
            image::DynamicImage::from_decoder(dec).map_err(|e| IoError::Decode(e.to_string()))?;
        drop(bytes);
        img.apply_orientation(exif_orientation);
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
            other => {
                let px = (size.w * size.h) as usize;
                let mut data: Vec<[f32; 4]> = Vec::with_capacity(px);
                let lut: Option<Vec<f32>> = (!linear).then(|| {
                    (0..=65535)
                        .map(|i| tf.decode(i as f64 / 65535.0) as f32)
                        .collect()
                });
                let decode = |v: f32| match &lut {
                    Some(l) => l[(v.clamp(0.0, 1.0) * 65535.0).round() as usize],
                    None => v,
                };
                let u16v = |v: u16| match &lut {
                    Some(l) => l[v as usize],
                    None => v as f32 / 65535.0,
                };
                match other {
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
                    image::DynamicImage::ImageRgba16(i) => data.extend(i.pixels().map(|p| {
                        [
                            u16v(p[0]),
                            u16v(p[1]),
                            u16v(p[2]),
                            p[3] as f32 / 65535.0,
                        ]
                    })),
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
                SourcePixels::Rgb(data)
            }
        };
        Ok(SourceImage::new(
            id,
            content_hash,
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
    fn rgb8_texels_region_expands_one_channel_pixels() {
        let p = Rgb8Pixels::new(vec![0, 128, 255], 1, linear_lut());
        let got = p.texels_region(3, 1..3, 0..1);
        let v1 = 128.0f32 / 255.0;
        let v2 = 1.0;
        assert_eq!(got, vec![[v1, v1, v1, 1.0], [v2, v2, v2, 1.0]]);
    }

    #[test]
    fn rgb8_texels_region_expands_two_channel_pixels() {
        let p = Rgb8Pixels::new(vec![0, 255, 255, 0], 2, linear_lut());
        let got = p.texels_region(2, 0..2, 0..1);
        assert_eq!(
            got,
            vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 1.0, 1.0, 0.0],
            ]
        );
    }

    #[test]
    fn rgb8_texels_region_reads_a_subrectangle_of_three_channel_pixels() {
        let p = Rgb8Pixels::new(
            vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
            3,
            linear_lut(),
        );
        assert_eq!(
            p.texels_region(2, 1..2, 0..2),
            vec![[0.0, 1.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]]
        );
    }

    #[test]
    fn rgb8_texels_region_expands_four_channel_pixels() {
        let p = Rgb8Pixels::new(vec![0, 0, 255, 128], 4, linear_lut());
        assert_eq!(
            p.texels_region(1, 0..1, 0..1),
            vec![[0.0, 0.0, 1.0, 128.0 / 255.0]]
        );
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
