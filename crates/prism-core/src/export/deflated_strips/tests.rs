use super::super::{ExportFormat, ExportImage, ExportPixels, ExportSpace, TiffMetadata, encode};
use super::*;
use tiff::encoder::Compression;
use tiff::encoder::colortype::{RGB8, RGB16};

fn image(size: Size, format: ExportFormat) -> ExportImage {
    let mut state = u64::from(size.w) << 32 | u64::from(size.h);
    let mut sample = move |i: u32| {
        state = crate::util::mix(state, 1);
        if (i / 4096).is_multiple_of(2) {
            state as u16
        } else {
            (i / 7) as u16
        }
    };
    let samples = 0..size.w * size.h * 3;
    ExportImage {
        size,
        pixels: match format {
            ExportFormat::Tiff16 => ExportPixels::Rgb16(samples.map(&mut sample).collect()),
            _ => ExportPixels::Rgb8(samples.map(|i| sample(i) as u8).collect()),
        },
        space: ExportSpace::Srgb.color_space(),
    }
}

fn written_by_the_tiff_crate(
    image: &ExportImage,
    format: ExportFormat,
    exif: Option<&[u8]>,
) -> Vec<u8> {
    let icc = crate::icc::write(&image.space);
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut cursor)
        .expect("a header")
        .with_compression(Compression::Deflate(LEVEL))
        .with_predictor(Predictor::Horizontal);
    let metadata = TiffMetadata::write_sub_directories(&mut encoder, Some(&icc), exif)
        .expect("sub-directories");
    let (w, h) = (image.size.w, image.size.h);
    match &image.pixels {
        ExportPixels::Rgb16(samples) => {
            assert_eq!(format, ExportFormat::Tiff16);
            let mut written = encoder.new_image::<RGB16>(w, h).expect("a directory");
            metadata.write_tags(written.encoder()).expect("tags");
            written.write_data(samples).expect("strips");
        }
        ExportPixels::Rgb8(samples) => {
            assert_eq!(format, ExportFormat::Tiff8);
            let mut written = encoder.new_image::<RGB8>(w, h).expect("a directory");
            metadata.write_tags(written.encoder()).expect("tags");
            written.write_data(samples).expect("strips");
        }
    }
    cursor.into_inner()
}

fn exif_with_both_sub_directories() -> Vec<u8> {
    let entry = |tag: u16, typ: u16, count: u32, value: u32| {
        [
            tag.to_le_bytes().as_slice(),
            &typ.to_le_bytes(),
            &count.to_le_bytes(),
            &value.to_le_bytes(),
        ]
        .concat()
    };
    const ASCII: u16 = 2;
    const LONG: u16 = 4;
    const IFD0_AT: u32 = 8;
    const MAKE_AT: u32 = IFD0_AT + 2 + 3 * 12 + 4;
    const EXIF_AT: u32 = MAKE_AT + 6;
    const GPS_AT: u32 = EXIF_AT + 2 + 12 + 4;
    let mut t = b"II*\0\x08\0\0\0\x03\0".to_vec();
    t.extend(entry(0x010F, ASCII, 6, MAKE_AT));
    t.extend(entry(0x8769, LONG, 1, EXIF_AT));
    t.extend(entry(0x8825, LONG, 1, GPS_AT));
    t.extend([0; 4]);
    t.extend(b"Prism\0");
    for (tag, value) in [(0x8827, 400), (0x0005, 1)] {
        t.extend(1u16.to_le_bytes());
        t.extend(entry(tag, LONG, 1, value));
        t.extend([0; 4]);
    }
    t
}

fn assert_same_file(size: Size, format: ExportFormat, exif: Option<&[u8]>) {
    let image = image(size, format);
    let ours = encode(&image, format, exif).expect("our strips");
    let theirs = written_by_the_tiff_crate(&image, format, exif);
    let first_difference = ours.iter().zip(&theirs).position(|(a, b)| a != b);
    assert!(
        ours == theirs,
        "{format:?} {size:?}: {} bytes against {}, first difference at {first_difference:?}",
        ours.len(),
        theirs.len()
    );
}

#[test]
fn a_file_of_one_strip_is_the_file_the_tiff_crate_writes() {
    let exif = exif_with_both_sub_directories();
    for format in [ExportFormat::Tiff8, ExportFormat::Tiff16] {
        for (w, h) in [(1, 1), (1, 9), (9, 1), (2, 2), (37, 21), (640, 480)] {
            assert_same_file(Size::new(w, h), format, None);
            assert_same_file(Size::new(w, h), format, Some(&exif));
        }
    }
}

#[test]
fn strips_deflated_in_batches_are_written_as_the_tiff_crate_writes_them() {
    let exif = exif_with_both_sub_directories();
    for format in [ExportFormat::Tiff8, ExportFormat::Tiff16] {
        for (w, h) in [(1001, 1000), (340_000, 61), (1, 700_001)] {
            assert_same_file(Size::new(w, h), format, Some(&exif));
        }
    }
}
