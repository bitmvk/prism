//! What an export is ([`ExportChoice`]: format, quality, bit depth, size, colour space,
//! sharpening, Keep location, Re-editable), making its file ([`render_file`]) and where it goes
//! ([`ExportLocation`], [`unique_name`]).
//!
//! Settings hold the defaults ([`crate::settings::Settings::export_choice`]); the export panel
//! ([`crate::export_ui`]) starts from them and changes only its own export, and the Library's
//! batch export uses them as they are. Every export is written straight to the export location
//! (the "Prism" album unless Settings picked a folder), a taken name getting a numeric suffix.

use crate::media::Media;
use crate::nd_export::{self, Notice, Original};
use prism_core::edit::EditRecord;
use prism_core::{
    Engine, ExportDepth, ExportFormat, ExportImage, ExportSize, ExportSpace, SharpenAmount,
    SharpenMedium, Sharpening,
};
use serde::{Deserialize, Serialize};

/// The file format choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileFormat {
    #[default]
    Jpeg,
    Png,
    Webp,
    Tiff,
    Jxl,
    Avif,
    /// Encoded by the phone's HEVC encoder ([`Media::encode_heic`]); offered only where
    /// [`Media::heic_supported`].
    Heic,
}

impl FileFormat {
    pub(crate) const ALL: [FileFormat; 7] = [
        Self::Jpeg,
        Self::Png,
        Self::Webp,
        Self::Tiff,
        Self::Jxl,
        Self::Avif,
        Self::Heic,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Webp => "WebP",
            Self::Tiff => "TIFF",
            Self::Jxl => "JPEG XL",
            Self::Avif => "AVIF",
            Self::Heic => "HEIC",
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Tiff => "tif",
            Self::Jxl => "jxl",
            Self::Avif => "avif",
            Self::Heic => "heic",
        }
    }

    /// Lossy: quality applies.
    pub(crate) fn lossy(self) -> bool {
        matches!(
            self,
            Self::Jpeg | Self::Webp | Self::Jxl | Self::Avif | Self::Heic
        )
    }

    /// Offers [`ExportQuality::Lossless`] besides its lossy qualities.
    pub(crate) fn has_lossless(self) -> bool {
        matches!(self, Self::Webp | Self::Jxl)
    }

    /// The higher bit depth it offers ("16-bit", AVIF's "10-bit"), if any.
    pub(crate) fn high_depth(self) -> Option<&'static str> {
        match self {
            Self::Png | Self::Tiff | Self::Jxl => Some("16-bit"),
            Self::Avif => Some("10-bit"),
            _ => None,
        }
    }

    /// Whether it can be tagged with `space`. HEIC's encoder only tags sRGB.
    pub(crate) fn supports(self, space: ColorSpaceChoice) -> bool {
        self != Self::Heic || space == ColorSpaceChoice::Srgb
    }

    /// Re-editable exports ([`nd_export`]) are JPEGs.
    pub(crate) fn reeditable(self) -> bool {
        self == Self::Jpeg
    }

    /// What the UI says about the options this format ignores, if any.
    pub(crate) fn note(self) -> Option<&'static str> {
        match self {
            Self::Jpeg => None,
            Self::Png | Self::Tiff => Some("Lossless: quality doesn't apply. Not re-editable (JPEG only)."),
            Self::Webp => Some("8-bit only. Not re-editable (JPEG only)."),
            Self::Jxl => Some("Not re-editable (JPEG only)."),
            Self::Avif => Some("Lossy only. Not re-editable (JPEG only)."),
            Self::Heic => Some("8-bit, sRGB only, lossy. Not re-editable (JPEG only)."),
        }
    }
}

/// Quality of lossy formats; [`Self::Lossless`] for the formats that offer it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportQuality {
    /// Smaller files (JPEG quality 80).
    Smaller,
    /// JPEG quality 92 (what exports used before this setting).
    #[default]
    High,
    /// JPEG quality 100.
    Maximum,
    /// WebP and JPEG XL only; other lossy formats use [`Self::Maximum`].
    Lossless,
}

impl ExportQuality {
    pub(crate) const ALL: [ExportQuality; 4] =
        [Self::Smaller, Self::High, Self::Maximum, Self::Lossless];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Smaller => "Smaller",
            Self::High => "High",
            Self::Maximum => "Maximum",
            Self::Lossless => "Lossless",
        }
    }

    /// The encoder quality (0–100) for `format`, `None` for lossless. Each format's scale is
    /// its own: these give similar-looking results.
    pub(crate) fn for_format(self, format: FileFormat) -> Option<u8> {
        let q = if self == Self::Lossless && !format.has_lossless() {
            Self::Maximum
        } else {
            self
        };
        let [smaller, high, max] = match format {
            FileFormat::Jpeg | FileFormat::Heic => [80, 92, 100],
            FileFormat::Webp => [75, 90, 100],
            // libjxl: 90 is visually lossless (distance 1).
            FileFormat::Jxl => [75, 90, 98],
            FileFormat::Avif => [60, 80, 95],
            FileFormat::Png | FileFormat::Tiff => return None,
        };
        match q {
            Self::Smaller => Some(smaller),
            Self::High => Some(high),
            Self::Maximum => Some(max),
            Self::Lossless => None,
        }
    }
}

/// Bit depth for the formats with more than 8 bits ([`FileFormat::high_depth`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BitDepthChoice {
    #[default]
    Eight,
    /// 16-bit (AVIF: 10-bit).
    High,
}

/// Export size: the edit's own, or a long edge (never upscaled).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SizeChoice {
    #[default]
    Original,
    LongEdge(u32),
}

impl SizeChoice {
    /// The long edges offered besides Original and a custom one.
    pub(crate) const PRESETS: [u32; 3] = [4096, 2048, 1080];
    /// Custom long edges are kept within these.
    pub(crate) const MIN_EDGE: u32 = 16;
    pub(crate) const MAX_EDGE: u32 = 65535;

    pub(crate) fn core(self) -> ExportSize {
        match self {
            Self::Original => ExportSize::Original,
            Self::LongEdge(px) => ExportSize::LongEdge(px),
        }
    }

    /// A custom long edge.
    pub(crate) fn custom(self) -> bool {
        matches!(self, Self::LongEdge(px) if !Self::PRESETS.contains(&px))
    }
}

/// Export colour space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorSpaceChoice {
    #[default]
    Srgb,
    DisplayP3,
    Rec2020,
}

impl ColorSpaceChoice {
    pub(crate) const ALL: [ColorSpaceChoice; 3] = [Self::Srgb, Self::DisplayP3, Self::Rec2020];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::DisplayP3 => "Display P3",
            Self::Rec2020 => "Rec. 2020",
        }
    }

    pub(crate) fn core(self) -> ExportSpace {
        match self {
            Self::Srgb => ExportSpace::Srgb,
            Self::DisplayP3 => ExportSpace::DisplayP3,
            Self::Rec2020 => ExportSpace::Rec2020,
        }
    }
}

/// Output sharpening: off, or for a medium at an amount (see [`Sharpening`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SharpenChoice {
    #[default]
    Off,
    On(Medium, Amount),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Medium {
    Screen,
    MattePaper,
    GlossyPaper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Amount {
    Low,
    Standard,
    High,
}

impl Medium {
    pub(crate) const ALL: [Medium; 3] = [Self::Screen, Self::MattePaper, Self::GlossyPaper];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Screen => "Screen",
            Self::MattePaper => "Matte paper",
            Self::GlossyPaper => "Glossy paper",
        }
    }
}

impl Amount {
    pub(crate) const ALL: [Amount; 3] = [Self::Low, Self::Standard, Self::High];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Standard => "Standard",
            Self::High => "High",
        }
    }
}

impl SharpenChoice {
    pub(crate) fn core(self) -> Option<Sharpening> {
        let Self::On(m, a) = self else {
            return None;
        };
        Some(Sharpening {
            medium: match m {
                Medium::Screen => SharpenMedium::Screen,
                Medium::MattePaper => SharpenMedium::MattePaper,
                Medium::GlossyPaper => SharpenMedium::GlossyPaper,
            },
            amount: match a {
                Amount::Low => SharpenAmount::Low,
                Amount::Standard => SharpenAmount::Standard,
                Amount::High => SharpenAmount::High,
            },
        })
    }
}

/// Where exports are written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportLocation {
    /// The "Prism" album: Pictures/Prism.
    #[default]
    PrismAlbum,
    /// A folder the user picked: a document tree URI on Android (its permission kept), a path
    /// on desktop, with its display name.
    Folder { uri: String, name: String },
}

impl ExportLocation {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::PrismAlbum => "Prism album".into(),
            Self::Folder { name, .. } => name.clone(),
        }
    }
}

/// One export's settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ExportChoice {
    pub(crate) format: FileFormat,
    pub(crate) quality: ExportQuality,
    pub(crate) depth: BitDepthChoice,
    pub(crate) size: SizeChoice,
    pub(crate) space: ColorSpaceChoice,
    pub(crate) sharpen: SharpenChoice,
    /// Keep the original's GPS position in the file's EXIF.
    pub(crate) keep_location: bool,
    /// Carry the edits and original ([`nd_export`]); JPEG only.
    pub(crate) reeditable: bool,
}

impl ExportChoice {
    /// The core format for everything but HEIC (which the platform encodes).
    pub(crate) fn core_format(&self) -> Option<ExportFormat> {
        let q = self.quality.for_format(self.format);
        let high = self.depth == BitDepthChoice::High;
        Some(match self.format {
            FileFormat::Jpeg => ExportFormat::Jpeg {
                quality: q.unwrap_or(100),
            },
            FileFormat::Png if high => ExportFormat::Png16,
            FileFormat::Png => ExportFormat::Png8,
            FileFormat::Webp => ExportFormat::WebP { quality: q },
            FileFormat::Tiff if high => ExportFormat::Tiff16,
            FileFormat::Tiff => ExportFormat::Tiff8,
            FileFormat::Jxl => ExportFormat::Jxl {
                quality: q,
                sixteen_bit: high,
            },
            FileFormat::Avif => ExportFormat::Avif {
                quality: q.unwrap_or(95),
                ten_bit: high,
            },
            FileFormat::Heic => return None,
        })
    }

    /// The colour space the file gets: the choice, unless the format can't carry it.
    pub(crate) fn effective_space(&self) -> ColorSpaceChoice {
        if self.format.supports(self.space) {
            self.space
        } else {
            ColorSpaceChoice::Srgb
        }
    }

    pub(crate) fn mime(&self) -> &'static str {
        match self.core_format() {
            Some(f) => f.mime(),
            None => "image/heic",
        }
    }
}

/// A finished export file and what to tell about it.
pub(crate) struct Rendered {
    pub(crate) bytes: Vec<u8>,
    pub(crate) notice: Option<Notice>,
}

/// Renders `rec` as `choice`'s file: the pixels at its size and colour space, sharpened, then
/// encoded with the original's EXIF (GPS only with Keep location). A JPEG goes through
/// [`nd_export::finish`] as before, which adds the EXIF and, when re-editable, the container.
/// HEIC pixels go to the platform's encoder (`media`). Run on a worker thread under the
/// render lock.
pub(crate) fn render_file(
    eng: &Engine,
    rec: &EditRecord,
    original: Option<&Original>,
    choice: &ExportChoice,
    media: &dyn Media,
) -> Result<Rendered, String> {
    let mut out = rec.clone();
    out.output.space = choice.effective_space().core().color_space();
    let core = choice.core_format();
    let depth = core.map_or(ExportDepth::Eight, |f| f.depth());
    let mut img = eng
        .export_image(&out, depth, choice.size.core(), choice.sharpen.core())
        .map_err(|e| e.to_string())?;
    if core.is_none() {
        // The HEVC encoder takes 4:2:0 pixels: even sides.
        img.crop_even();
    }
    if let Some(ExportFormat::Jpeg { quality }) = core {
        let jpeg = prism_core::export::encode(&img, ExportFormat::Jpeg { quality }, None)
            .map_err(|e| e.to_string())?;
        let opts = nd_export::Options {
            reeditable: choice.reeditable,
            keep_location: choice.keep_location,
        };
        // The container keeps the record as edited, not this export's output space.
        let (bytes, notice) = nd_export::finish(jpeg, original, rec, opts);
        return Ok(Rendered { bytes, notice });
    }
    let (exif, notice) = exif_for(&img, original, choice.keep_location);
    let bytes = match core {
        Some(fmt) => {
            prism_core::export::encode(&img, fmt, exif.as_deref()).map_err(|e| e.to_string())?
        }
        None => media.encode_heic(
            &img,
            choice.quality.for_format(FileFormat::Heic).unwrap_or(92),
            exif.as_deref(),
        )?,
    };
    Ok(Rendered { bytes, notice })
}

/// The original's EXIF for an export of `img` ([`crate::exif::for_export`]), or why not.
fn exif_for(
    img: &ExportImage,
    original: Option<&Original>,
    keep_location: bool,
) -> (Option<Vec<u8>>, Option<Notice>) {
    let Some(t) = original.and_then(|o| o.exif.as_deref()) else {
        return (None, None);
    };
    match crate::exif::for_export(t, img.size.w, img.size.h, keep_location) {
        Some(e) => (Some(e), None),
        None => (
            None,
            Some(Notice {
                text: "The original's EXIF couldn't be copied.".into(),
                warning: true,
            }),
        ),
    }
}

/// `img` (8-bit sRGB, even sides) as full-range I420 with BT.709 matrix coefficients, matching
/// the BT.709 colour standard the HEVC encoder tags it with: the Y plane, then U and V at half
/// size, each chroma sample the average of its 2×2 pixels. What the HEVC encoder takes
/// ([`Media::encode_heic`]).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn i420(img: &ExportImage) -> Vec<u8> {
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let rgb = img.to_rgb8();
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        [rgb[i], rgb[i + 1], rgb[i + 2]].map(|v| v as f32)
    };
    let mut out = vec![0u8; w * h + 2 * (w / 2) * (h / 2)];
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = px(x, y);
            out[y * w + x] = luma(r, g, b).round().clamp(0.0, 255.0) as u8;
        }
    }
    let (cw, ch) = (w / 2, h / 2);
    for y in 0..ch {
        for x in 0..cw {
            let mut s = [0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = px(2 * x + dx, 2 * y + dy);
                (0..3).for_each(|c| s[c] += p[c] / 4.0);
            }
            let [r, g, b] = s;
            let l = luma(r, g, b);
            let u = (b - l) / 1.8556 + 128.0;
            let v = (r - l) / 1.5748 + 128.0;
            out[w * h + y * cw + x] = u.round().clamp(0.0, 255.0) as u8;
            out[w * h + cw * ch + y * cw + x] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// BT.709 luma.
fn luma(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Image extensions a typed name may end with: dropped before the format's own is added.
const IMAGE_EXTENSIONS: [&str; 10] = [
    "jpg", "jpeg", "png", "webp", "tif", "tiff", "jxl", "avif", "heic", "heif",
];

/// The export's file name: `stem` (or "photo" when empty) made safe, with `ext`. A typed image
/// extension ("beach.jpg") is dropped, so it isn't doubled.
pub(crate) fn file_name(stem: &str, ext: &str) -> String {
    let stem = stem.trim();
    let stem = match stem.rsplit_once('.') {
        Some((s, e)) if IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)) => s,
        _ => stem,
    };
    let clean: String = stem
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim_start_matches('.');
    let stem = if clean.is_empty() { "photo" } else { clean };
    format!("{stem}.{ext}")
}

/// `name`'s stem (before the last dot).
pub(crate) fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s,
        _ => name,
    }
}

/// `name`, or the first of `stem (1).ext`, `stem (2).ext`, … that `taken` doesn't hold
/// (compared without case, as Android's storage does).
pub(crate) fn unique_name(name: &str, taken: &[String]) -> String {
    let is_taken = |n: &str| taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    if !is_taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    (1..)
        .map(|i| format!("{stem} ({i}){ext}"))
        .find(|n| !is_taken(n))
        .expect("a free name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_the_next_free_number() {
        let taken = vec!["a.jpg".to_string(), "A (1).JPG".into(), "b".into()];
        assert_eq!(unique_name("c.jpg", &taken), "c.jpg");
        assert_eq!(unique_name("a.jpg", &taken), "a (2).jpg");
        assert_eq!(unique_name("b", &taken), "b (1)");
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(file_name(" IMG/01:x ", "jpg"), "IMG_01_x.jpg");
        assert_eq!(file_name("", "png"), "photo.png");
        assert_eq!(file_name("..hidden", "png"), "hidden.png");
        // A typed image extension isn't doubled; other dots stay.
        assert_eq!(file_name("beach.JPG", "png"), "beach.png");
        assert_eq!(file_name("beach.tiff", "tif"), "beach.tif");
        assert_eq!(file_name("v1.2", "png"), "v1.2.png");
        assert_eq!(stem("IMG_1.dng"), "IMG_1");
        assert_eq!(stem(".x"), ".x");
    }

    #[test]
    fn qualities_and_depths_map_per_format() {
        let mut c = ExportChoice {
            format: FileFormat::Webp,
            quality: ExportQuality::Lossless,
            ..Default::default()
        };
        assert_eq!(c.core_format(), Some(ExportFormat::WebP { quality: None }));
        c.format = FileFormat::Avif;
        c.depth = BitDepthChoice::High;
        // AVIF has no lossless: its maximum quality instead.
        assert_eq!(
            c.core_format(),
            Some(ExportFormat::Avif {
                quality: 95,
                ten_bit: true
            })
        );
        c.format = FileFormat::Tiff;
        assert_eq!(c.core_format(), Some(ExportFormat::Tiff16));
        c.format = FileFormat::Heic;
        c.space = ColorSpaceChoice::DisplayP3;
        assert_eq!(c.core_format(), None);
        assert_eq!(c.effective_space(), ColorSpaceChoice::Srgb);
        assert_eq!(c.mime(), "image/heic");
    }

    #[test]
    fn i420_has_full_range_bt709_luma_and_neutral_grey_chroma() {
        let img = ExportImage {
            size: prism_core::Size::new(2, 2),
            pixels: prism_core::ExportPixels::Rgb8(vec![255, 255, 255, 0, 0, 0, 128, 128, 128, 255, 0, 0]),
            space: ExportSpace::Srgb.color_space(),
        };
        let yuv = i420(&img);
        assert_eq!(yuv.len(), 6);
        assert_eq!(&yuv[..3], &[255, 0, 128]);
        assert_eq!(yuv[3], 54, "red's BT.709 luma (0.2126)");
        // The 2×2 average is reddish: V above neutral, U below.
        assert!(yuv[5] > 128 && yuv[4] < 128);
    }

    #[test]
    fn choices_are_stored_by_name() {
        let s = serde_json::to_string(&SharpenChoice::On(Medium::MattePaper, Amount::High))
            .unwrap();
        assert_eq!(s, r#"{"on":["matte_paper","high"]}"#);
        let l: ExportLocation =
            serde_json::from_str(r#"{"folder":{"uri":"content://x","name":"X"}}"#).unwrap();
        assert_eq!(l.label(), "X");
        assert_eq!(
            serde_json::to_string(&SizeChoice::LongEdge(2048)).unwrap(),
            r#"{"long_edge":2048}"#
        );
    }
}
