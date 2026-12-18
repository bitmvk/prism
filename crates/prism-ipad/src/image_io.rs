#![allow(unsafe_code)]

use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType,
    CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};
use prism_editor::editor::platform::{ExportImage, Thumb};

const RGBA_BYTES: usize = 4;
const BITS_PER_CHANNEL: usize = 8;
const HEIC_TYPE: &str = "public.heic";
const FIRST_IMAGE: usize = 0;

type Options = CFDictionary<CFString, CFType>;

pub(crate) fn decode(
    bytes: &[u8],
    long_edge: Option<u32>,
    max_pixels: u64,
) -> Result<Option<Thumb>, String> {
    let data = CFData::from_bytes(bytes);
    let Some(source) = (unsafe { CGImageSource::with_data(&data, None) }) else {
        return Ok(None);
    };
    let Some((width, height)) = size_of(&source) else {
        return Ok(None);
    };
    let longest = long_edge_within(width, height, long_edge, max_pixels);
    let longest = CFNumber::new_i64(i64::from(longest));
    let yes = CFBoolean::new(true);
    let options = Options::from_slices(
        &[
            unsafe { kCGImageSourceCreateThumbnailFromImageAlways },
            unsafe { kCGImageSourceCreateThumbnailWithTransform },
            unsafe { kCGImageSourceThumbnailMaxPixelSize },
        ],
        &[yes.as_ref(), yes.as_ref(), longest.as_ref()],
    );
    match unsafe { source.thumbnail_at_index(FIRST_IMAGE, Some(options.as_opaque())) } {
        Some(image) => upright_srgb(&image).map(Some),
        None => Ok(None),
    }
}

fn size_of(source: &CGImageSource) -> Option<(u32, u32)> {
    let properties = unsafe { source.properties_at_index(FIRST_IMAGE, None) }?;
    let properties: CFRetained<Options> =
        unsafe { CFRetained::cast_unchecked::<Options>(properties) };
    let side = |key: &CFString| {
        let side = properties.get(key)?.downcast::<CFNumber>().ok()?.as_i64()?;
        u32::try_from(side).ok().filter(|side| *side > 0)
    };
    Some((
        side(unsafe { kCGImagePropertyPixelWidth })?,
        side(unsafe { kCGImagePropertyPixelHeight })?,
    ))
}

fn long_edge_within(width: u32, height: u32, wanted: Option<u32>, max_pixels: u64) -> u32 {
    let longest = width.max(height);
    let pixels = u64::from(width) * u64::from(height);
    let fitting = if pixels > max_pixels {
        (f64::from(longest) * (max_pixels as f64 / pixels as f64).sqrt()) as u32
    } else {
        longest
    };
    fitting.min(wanted.unwrap_or(u32::MAX)).max(1)
}

fn upright_srgb(image: &CGImage) -> Result<Thumb, String> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    drawn_into_srgb(width, height, |context, whole| {
        CGContext::draw_image(Some(context), whole, Some(image));
    })
}

pub(crate) fn drawn_into_srgb(
    width: usize,
    height: usize,
    draw: impl FnOnce(&CGContext, CGRect),
) -> Result<Thumb, String> {
    let unavailable = || "the system can't draw this picture".to_string();
    let srgb =
        CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or_else(unavailable)?;
    let mut rgba = vec![0u8; width * height * RGBA_BYTES];
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            BITS_PER_CHANNEL,
            width * RGBA_BYTES,
            Some(&srgb),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }
    .ok_or_else(unavailable)?;
    let whole = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    draw(&context, whole);
    drop(context);
    make_alpha_straight(&mut rgba);
    Ok(Thumb {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

fn make_alpha_straight(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<RGBA_BYTES>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 || alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
    }
}

pub(crate) fn encodes_heic() -> bool {
    let out = CFMutableData::new(None, 0);
    out.is_some_and(|out| heic_destination(&out).is_some())
}

fn heic_destination(out: &CFMutableData) -> Option<CFRetained<CGImageDestination>> {
    unsafe { CGImageDestination::with_data(out, &CFString::from_static_str(HEIC_TYPE), 1, None) }
}

pub(crate) fn encode_heic(
    image: &ExportImage,
    quality: u8,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let png = prism_core::export::encode(image, prism_core::export::ExportFormat::Png8, exif)
        .map_err(|e| e.to_string())?;
    let png = CFData::from_bytes(&png);
    let refused = || "the system couldn't encode HEIC".to_string();
    let source = unsafe { CGImageSource::with_data(&png, None) }.ok_or_else(refused)?;
    let out = CFMutableData::new(None, 0).ok_or_else(refused)?;
    let destination = heic_destination(&out).ok_or_else(refused)?;
    let quality = CFNumber::new_f64(f64::from(quality.min(100)) / 100.0);
    let options = Options::from_slices(
        &[unsafe { kCGImageDestinationLossyCompressionQuality }],
        &[quality.as_ref()],
    );
    unsafe {
        destination.add_image_from_source(&source, FIRST_IMAGE, Some(options.as_opaque()));
    }
    match unsafe { destination.finalize() } {
        true => Ok(out.to_vec()),
        false => Err(refused()),
    }
}
