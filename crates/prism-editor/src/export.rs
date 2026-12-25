use crate::media::Media;
use prism_core::edit::EditRecord;
use prism_core::parallel::for_each_row_in_parallel;
use prism_core::{
    DynamicRange, Engine, ExportDepth, ExportFormat, ExportImage, ExportSize, ExportSpace,
    SharpenAmount, SharpenMedium, Sharpening,
};
use serde::{Deserialize, Serialize};

const LIBJXL_VISUALLY_LOSSLESS_DISTANCE_1_QUALITY: u8 = 90;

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

    pub(crate) fn lossy(self) -> bool {
        matches!(
            self,
            Self::Jpeg | Self::Webp | Self::Jxl | Self::Avif | Self::Heic
        )
    }

    pub(crate) fn has_lossless(self) -> bool {
        matches!(self, Self::Webp | Self::Jxl)
    }

    pub(crate) fn high_depth(self) -> Option<&'static str> {
        match self {
            Self::Png | Self::Tiff | Self::Jxl => Some("16-bit"),
            Self::Avif => Some("10-bit"),
            _ => None,
        }
    }

    pub(crate) fn holds(self, range: DynamicRange) -> bool {
        match range {
            DynamicRange::Sdr => true,
            DynamicRange::Hdr => matches!(self, Self::Jxl | Self::Avif),
        }
    }

    pub(crate) fn supports(self, space: ExportSpace) -> bool {
        let has_a_name_for_it = match self {
            Self::Heic => space == ExportSpace::Srgb,
            Self::Avif => space != ExportSpace::Rec709Gamma24,
            _ => true,
        };
        has_a_name_for_it && self.holds(space.dynamic_range())
    }

    pub(crate) fn note(self) -> Option<&'static str> {
        match self {
            Self::Jpeg => None,
            Self::Png | Self::Tiff => Some("Lossless: quality doesn't apply."),
            Self::Webp => Some("8-bit only."),
            Self::Jxl => None,
            Self::Avif => Some("Lossy only."),
            Self::Heic => Some("8-bit, sRGB only, lossy."),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportQuality {
    Smaller,
    #[default]
    High,
    Maximum,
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BitDepthChoice {
    #[default]
    Eight,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SharpenChoice {
    #[default]
    Off,
    On(SharpenMedium, SharpenAmount),
}

impl SharpenChoice {
    fn sharpening(self) -> Option<Sharpening> {
        match self {
            Self::Off => None,
            Self::On(medium, amount) => Some(Sharpening { medium, amount }),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportLocation {
    #[default]
    PrismAlbum,
    Folder {
        uri: String,
        name: String,
    },
}

impl ExportLocation {
    pub fn label(&self) -> String {
        match self {
            Self::PrismAlbum => "Prism album".into(),
            Self::Folder { name, .. } => name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoder {
    Core(ExportFormat),
    PlatformHeic { quality: u8 },
}

impl Encoder {
    fn depth(self) -> ExportDepth {
        match self {
            Self::Core(format) => format.depth(),
            Self::PlatformHeic { .. } => ExportDepth::Eight,
        }
    }

    pub(crate) fn mime(self) -> &'static str {
        match self {
            Self::Core(format) => format.mime(),
            Self::PlatformHeic { .. } => "image/heic",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ExportChoice {
    pub(crate) format: FileFormat,
    pub(crate) quality: ExportQuality,
    pub(crate) depth: BitDepthChoice,
    pub(crate) size: ExportSize,
    pub(crate) space: ExportSpace,
    pub(crate) sharpen: SharpenChoice,
    pub(crate) keep_location: bool,
}

impl ExportChoice {
    pub(crate) fn dynamic_range(&self) -> DynamicRange {
        self.space.dynamic_range()
    }

    pub(crate) fn encoder(&self) -> Encoder {
        let level = |smaller, high, maximum| match self.quality {
            ExportQuality::Smaller => smaller,
            ExportQuality::High => high,
            ExportQuality::Maximum | ExportQuality::Lossless => maximum,
        };
        let lossy = self.quality != ExportQuality::Lossless;
        let high = self.depth == BitDepthChoice::High || self.dynamic_range() == DynamicRange::Hdr;
        Encoder::Core(match self.format {
            FileFormat::Heic => {
                return Encoder::PlatformHeic {
                    quality: level(80, 92, 100),
                };
            }
            FileFormat::Jpeg => ExportFormat::Jpeg {
                quality: level(80, 92, 100),
            },
            FileFormat::Png if high => ExportFormat::Png16,
            FileFormat::Png => ExportFormat::Png8,
            FileFormat::Webp => ExportFormat::WebP {
                quality: lossy.then_some(level(75, 90, 100)),
            },
            FileFormat::Tiff if high => ExportFormat::Tiff16,
            FileFormat::Tiff => ExportFormat::Tiff8,
            FileFormat::Jxl => ExportFormat::Jxl {
                quality: lossy.then_some(level(
                    75,
                    LIBJXL_VISUALLY_LOSSLESS_DISTANCE_1_QUALITY,
                    98,
                )),
                sixteen_bit: high,
            },
            FileFormat::Avif => ExportFormat::Avif {
                quality: level(60, 80, 95),
                ten_bit: high,
            },
        })
    }

    pub(crate) fn effective_space(&self) -> ExportSpace {
        if self.format.supports(self.space) {
            self.space
        } else {
            ExportSpace::Srgb
        }
    }
}

pub(crate) struct RenderedPhoto {
    img: ExportImage,
    encoder: Encoder,
    exif: Option<Vec<u8>>,
    warning: Option<String>,
}

pub(crate) struct EncodedFile {
    pub(crate) bytes: Vec<u8>,
    pub(crate) warning: Option<String>,
}

pub(crate) fn render_photo(
    eng: &Engine,
    rec: &EditRecord,
    source_exif: Option<&[u8]>,
    choice: &ExportChoice,
) -> Result<RenderedPhoto, String> {
    let encoder = choice.encoder();
    let depth = encoder.depth();
    let mut out = rec.clone();
    let output = choice.effective_space().output(depth);
    out.edit(eng.registry(), |out| out.set_output(output));
    let mut img = eng
        .export_image(&out, depth, choice.size, choice.sharpen.sharpening())
        .map_err(|e| e.to_string())?;
    if let Encoder::PlatformHeic { .. } = encoder {
        img.crop_even().map_err(|e| e.to_string())?;
    }
    let (exif, warning) = exif_for(&img, source_exif, choice);
    Ok(RenderedPhoto {
        img,
        encoder,
        exif,
        warning,
    })
}

pub(crate) fn encode_file(photo: RenderedPhoto, media: &dyn Media) -> Result<EncodedFile, String> {
    let RenderedPhoto {
        img,
        encoder,
        exif,
        warning,
    } = photo;
    let bytes = match encoder {
        Encoder::Core(format) => {
            prism_core::export::encode(&img, format, exif.as_deref()).map_err(|e| e.to_string())?
        }
        Encoder::PlatformHeic { quality } => media.encode_heic(&img, quality, exif.as_deref())?,
    };
    Ok(EncodedFile { bytes, warning })
}

fn exif_for(
    img: &ExportImage,
    source_exif: Option<&[u8]>,
    choice: &ExportChoice,
) -> (Option<Vec<u8>>, Option<String>) {
    let Some(t) = source_exif else {
        return (None, None);
    };
    match crate::exif::for_export(t, img.size.w, img.size.h, choice.keep_location) {
        Some(e) if choice.format == FileFormat::Jpeg && !prism_core::jpeg::fits_exif_app1(&e) => (
            None,
            Some("The original's EXIF is too large to copy.".into()),
        ),
        Some(e) => (Some(e), None),
        None => (None, Some("The original's EXIF couldn't be copied.".into())),
    }
}

pub fn i420(img: &ExportImage) -> Vec<u8> {
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let rgb = img.to_rgb8();
    let (cw, ch) = (w / 2, h / 2);
    let mut out = vec![0u8; w * h + 2 * cw * ch];
    let (luma, chroma) = out.split_at_mut(w * h);
    let (cb, cr) = chroma.split_at_mut(cw * ch);
    let mut cb_rows = cb.chunks_mut(cw.max(1));
    let mut cr_rows = cr.chunks_mut(cw.max(1));
    let row_pairs = (luma.chunks_mut((2 * w).max(1)))
        .map(|luma| {
            let [cb, cr] = [&mut cb_rows, &mut cr_rows].map(|c| c.next().unwrap_or_default());
            (luma, cb, cr)
        })
        .collect();
    for_each_row_in_parallel(row_pairs, 3 * w, |pair, (luma, cb, cr)| {
        i420_row_pair(&rgb, w, 2 * pair, luma, cb, cr);
    });
    out
}

fn i420_row_pair(rgb: &[u8], w: usize, top: usize, luma: &mut [u8], cb: &mut [u8], cr: &mut [u8]) {
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        [rgb[i], rgb[i + 1], rgb[i + 2]].map(|v| v as f32)
    };
    let code = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    for (dy, row) in luma.chunks_mut(w).enumerate() {
        for (x, out) in row.iter_mut().enumerate() {
            let [r, g, b] = px(x, top + dy);
            *out = code(bt709_luma(r, g, b));
        }
    }
    let the_last_row_of_an_odd_height = luma.len() < 2 * w;
    if the_last_row_of_an_odd_height {
        return;
    }
    for (x, (cb, cr)) in cb.iter_mut().zip(cr).enumerate() {
        let mut s = [0f32; 3];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let p = px(2 * x + dx, top + dy);
            (0..3).for_each(|c| s[c] += p[c] / 4.0);
        }
        let [r, g, b] = s;
        let l = bt709_luma(r, g, b);
        let [blue, red] = bt709_chroma(r, b, l);
        *cb = code(blue + FULL_RANGE_CHROMA_ZERO);
        *cr = code(red + FULL_RANGE_CHROMA_ZERO);
    }
}

const BT709_CB_DIVISOR: f32 = 1.8556;
const BT709_CR_DIVISOR: f32 = 1.5748;
const FULL_RANGE_CHROMA_ZERO: f32 = 128.0;

pub(crate) fn bt709_luma(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub(crate) fn bt709_chroma(r: f32, b: f32, luma: f32) -> [f32; 2] {
    [(b - luma) / BT709_CB_DIVISOR, (r - luma) / BT709_CR_DIVISOR]
}

const IMAGE_EXTENSIONS: [&str; 10] = [
    "jpg", "jpeg", "png", "webp", "tif", "tiff", "jxl", "avif", "heic", "heif",
];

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

pub(crate) fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s,
        _ => name,
    }
}

pub fn unique_name(name: &str, taken: &[String]) -> String {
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
    fn a_name_taken_in_any_case_like_android_storage_gets_the_next_free_number() {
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
        assert_eq!(
            c.encoder(),
            Encoder::Core(ExportFormat::WebP { quality: None })
        );
        c.format = FileFormat::Avif;
        c.depth = BitDepthChoice::High;
        assert_eq!(
            c.encoder(),
            Encoder::Core(ExportFormat::Avif {
                quality: 95,
                ten_bit: true
            })
        );
        c.format = FileFormat::Tiff;
        assert_eq!(c.encoder(), Encoder::Core(ExportFormat::Tiff16));
        c.format = FileFormat::Heic;
        c.space = ExportSpace::DisplayP3;
        assert_eq!(c.encoder(), Encoder::PlatformHeic { quality: 100 });
        assert_eq!(c.effective_space(), ExportSpace::Srgb);
        assert_eq!(c.encoder().mime(), "image/heic");
    }

    #[test]
    fn hdr_is_written_only_by_formats_that_can_say_so_and_never_at_8_bits() {
        for space in [ExportSpace::Rec2100Pq, ExportSpace::Rec2100Hlg] {
            for format in FileFormat::ALL {
                let choice = ExportChoice {
                    format,
                    space,
                    depth: BitDepthChoice::Eight,
                    ..Default::default()
                };
                assert_eq!(
                    format.supports(space),
                    matches!(choice.encoder(), Encoder::Core(f) if f.says_its_pixels_are_hdr()),
                    "{format:?}"
                );
                if format.supports(space) {
                    let depth = choice.encoder().depth();
                    assert_eq!(depth, ExportDepth::Sixteen, "{format:?}");
                }
            }
        }
    }

    #[test]
    fn every_space_a_format_supports_can_be_written_in_it() {
        let eng = crate::app_tests::engine_with(vec![]);
        let flat =
            prism_core::testing::flat_source("flat", prism_core::Size::new(16, 16), [0.4; 3]);
        let photo = prism_core::testing::add_photo(&eng, flat);
        for format in FileFormat::ALL {
            if format == FileFormat::Heic {
                continue;
            }
            for space in ExportSpace::ALL {
                let choice = ExportChoice {
                    format,
                    space,
                    ..Default::default()
                };
                if !format.supports(space) {
                    assert_eq!(choice.effective_space(), ExportSpace::Srgb);
                    continue;
                }
                let rendered = render_photo(&eng, &photo.rec, None, &choice).unwrap();
                let written = encode_file(rendered, &crate::media::NoMedia);
                assert!(written.is_ok(), "{format:?} {space:?}: {:?}", written.err());
            }
        }
    }

    #[test]
    fn a_heic_of_a_photo_one_pixel_wide_is_refused_and_every_other_format_writes_it() {
        let eng = crate::app_tests::engine_with(vec![]);
        for size in [prism_core::Size::new(1, 9), prism_core::Size::new(9, 1)] {
            let flat = prism_core::testing::flat_source("line", size, [0.4; 3]);
            let photo = prism_core::testing::add_photo(&eng, flat);
            for format in FileFormat::ALL {
                let choice = ExportChoice {
                    format,
                    ..Default::default()
                };
                let rendered = render_photo(&eng, &photo.rec, None, &choice);
                assert_eq!(
                    rendered.is_err(),
                    format == FileFormat::Heic,
                    "{format:?} {size:?}"
                );
            }
        }
    }

    const GREY_BETWEEN_TWO_8_BIT_CODES: f32 = 0.2;

    fn red_codes_of_an_exported_flat(
        grey: f32,
        choice: &ExportChoice,
    ) -> std::collections::BTreeSet<u16> {
        let eng = crate::app_tests::engine_with(vec![]);
        let size = prism_core::Size::new(64, 64);
        let flat = prism_core::testing::flat_source("flat", size, [grey; 3]);
        let photo = prism_core::testing::add_photo(&eng, flat);
        let rendered = render_photo(&eng, &photo.rec, None, choice).unwrap();
        let file = encode_file(rendered, &crate::media::NoMedia).unwrap();
        let image = image::load_from_memory(&file.bytes).unwrap().into_rgb16();
        image.pixels().map(|p| p.0[0]).collect()
    }

    #[test]
    fn an_8_bit_export_is_dithered_by_one_code_sharpened_or_not() {
        let codes = |choice: &ExportChoice| {
            red_codes_of_an_exported_flat(GREY_BETWEEN_TWO_8_BIT_CODES, choice)
        };
        let png = ExportChoice {
            format: FileFormat::Png,
            ..Default::default()
        };
        let unsharpened = codes(&png);
        assert!(
            unsharpened.len() >= 2,
            "a grey between two codes mixes both"
        );
        let sharpened = ExportChoice {
            sharpen: SharpenChoice::On(SharpenMedium::MattePaper, SharpenAmount::High),
            ..png.clone()
        };
        assert_eq!(
            codes(&sharpened),
            unsharpened,
            "sharpening comes before the dither and leaves a flat grey alone"
        );
        let sixteen_bit = ExportChoice {
            depth: BitDepthChoice::High,
            ..png
        };
        assert_eq!(codes(&sixteen_bit).len(), 1);
    }

    #[test]
    fn a_dithered_export_keeps_black_and_white_free_of_noise() {
        let png = ExportChoice {
            format: FileFormat::Png,
            ..Default::default()
        };
        for (grey, code) in [(0.0, 0), (1.0, u16::MAX)] {
            let codes = red_codes_of_an_exported_flat(grey, &png);
            assert_eq!(codes.into_iter().collect::<Vec<_>>(), [code]);
        }
    }

    #[test]
    fn i420_has_full_range_bt709_luma_and_neutral_grey_chroma() {
        let img = ExportImage {
            size: prism_core::Size::new(2, 2),
            pixels: prism_core::ExportPixels::Rgb8(vec![
                255, 255, 255, 0, 0, 0, 128, 128, 128, 255, 0, 0,
            ]),
            space: ExportSpace::Srgb.color_space(),
        };
        let yuv = i420(&img);
        assert_eq!(yuv.len(), 6);
        assert_eq!(&yuv[..3], &[255, 0, 128]);
        assert_eq!(yuv[3], 54, "red's BT.709 luma (0.2126)");
        assert!(yuv[5] > 128 && yuv[4] < 128);
    }

    fn i420_a_plane_at_a_time(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
        let px = |x: usize, y: usize| {
            let i = (y * w + x) * 3;
            [rgb[i], rgb[i + 1], rgb[i + 2]].map(|v| v as f32)
        };
        let (cw, ch) = (w / 2, h / 2);
        let chroma_sample = |x: usize, y: usize| {
            let mut s = [0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = px(2 * x + dx, 2 * y + dy);
                (0..3).for_each(|c| s[c] += p[c] / 4.0);
            }
            s
        };
        let code = |v: f32| v.round().clamp(0.0, 255.0) as u8;
        let mut out = Vec::new();
        for y in 0..h {
            out.extend((0..w).map(|x| {
                let [r, g, b] = px(x, y);
                code(bt709_luma(r, g, b))
            }));
        }
        for (channel, divisor) in [(2, BT709_CB_DIVISOR), (0, BT709_CR_DIVISOR)] {
            for y in 0..ch {
                out.extend((0..cw).map(|x| {
                    let s = chroma_sample(x, y);
                    let l = bt709_luma(s[0], s[1], s[2]);
                    code((s[channel] - l) / divisor + FULL_RANGE_CHROMA_ZERO)
                }));
            }
        }
        out
    }

    #[test]
    fn i420_in_bands_of_rows_gives_the_bytes_of_one_plane_at_a_time_at_any_size() {
        let sizes = [
            (1, 1),
            (1, 9),
            (9, 1),
            (2, 2),
            (3, 5),
            (7, 64),
            (64, 7),
            (641, 483),
        ];
        for (w, h) in sizes {
            let rgb: Vec<u8> = (0..w * h * 3)
                .map(|i: usize| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
                .collect();
            let img = ExportImage {
                size: prism_core::Size::new(w as u32, h as u32),
                pixels: prism_core::ExportPixels::Rgb8(rgb.clone()),
                space: ExportSpace::Srgb.color_space(),
            };
            assert!(i420(&img) == i420_a_plane_at_a_time(&rgb, w, h), "{w}x{h}");
        }
    }

    #[test]
    fn choices_are_stored_by_name() {
        let s = serde_json::to_string(&SharpenChoice::On(
            SharpenMedium::MattePaper,
            SharpenAmount::High,
        ))
        .unwrap();
        assert_eq!(s, r#"{"on":["matte_paper","high"]}"#);
        let l: ExportLocation =
            serde_json::from_str(r#"{"folder":{"uri":"content://x","name":"X"}}"#).unwrap();
        assert_eq!(l.label(), "X");
        assert_eq!(
            serde_json::to_string(&ExportSize::LongEdge(2048)).unwrap(),
            r#"{"long_edge":2048}"#
        );
        let named = |names: &[&str]| serde_json::to_string(names).unwrap();
        assert_eq!(
            serde_json::to_string(&ExportSpace::ALL).unwrap(),
            named(&[
                "srgb",
                "rec709_gamma22",
                "rec709_gamma24",
                "display_p3",
                "rec2020",
                "rec2100_pq",
                "rec2100_hlg",
            ])
        );
        assert_eq!(
            serde_json::to_string(&SharpenMedium::ALL).unwrap(),
            named(&["screen", "matte_paper", "glossy_paper"])
        );
        assert_eq!(
            serde_json::to_string(&SharpenAmount::ALL).unwrap(),
            named(&["low", "standard", "high"])
        );
    }
}
