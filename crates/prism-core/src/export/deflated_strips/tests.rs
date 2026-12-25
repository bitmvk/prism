use super::super::{ExportFormat, ExportImage, ExportPixels, ExportSpace, TiffMetadata, encode};
use super::*;
use tiff::decoder::Decoder;
use tiff::decoder::ifd::Value;
use tiff::encoder::Compression;
use tiff::encoder::colortype::{RGB8, RGB16};
use tiff::tags::IfdPointer;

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

const ISO_SPEED: u16 = 0x8827;
const ISO: u32 = 400;
const GPS_LATITUDE: u16 = 0x0002;
const LATITUDE_DEGREES_MINUTES_SECONDS: [(u32, u32); 3] = [(12, 1), (58, 1), (1776, 100)];
const GPS_ALTITUDE_REF: u16 = 0x0005;
const BELOW_SEA_LEVEL: u32 = 1;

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
    const RATIONAL: u16 = 5;
    const IFD0_AT: u32 = 8;
    const MAKE_AT: u32 = IFD0_AT + 2 + 3 * 12 + 4;
    const EXIF_AT: u32 = MAKE_AT + 6;
    const GPS_AT: u32 = EXIF_AT + 2 + 12 + 4;
    const LATITUDE_AT: u32 = GPS_AT + 2 + 2 * 12 + 4;
    let mut t = b"II*\0\x08\0\0\0\x03\0".to_vec();
    t.extend(entry(0x010F, ASCII, 6, MAKE_AT));
    t.extend(entry(0x8769, LONG, 1, EXIF_AT));
    t.extend(entry(0x8825, LONG, 1, GPS_AT));
    t.extend([0; 4]);
    t.extend(b"Prism\0");

    t.extend(1u16.to_le_bytes());
    t.extend(entry(ISO_SPEED, LONG, 1, ISO));
    t.extend([0; 4]);

    t.extend(2u16.to_le_bytes());
    t.extend(entry(GPS_LATITUDE, RATIONAL, 3, LATITUDE_AT));
    t.extend(entry(GPS_ALTITUDE_REF, LONG, 1, BELOW_SEA_LEVEL));
    t.extend([0; 4]);
    for (numerator, denominator) in LATITUDE_DEGREES_MINUTES_SECONDS {
        t.extend(numerator.to_le_bytes());
        t.extend(denominator.to_le_bytes());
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
fn the_written_file_reads_back_with_its_exif_gps_and_icc_tags() {
    let exif = exif_with_both_sub_directories();
    for format in [ExportFormat::Tiff8, ExportFormat::Tiff16] {
        let image = image(Size::new(37, 21), format);
        let file = encode(&image, format, Some(&exif)).expect("a tiff");
        let mut decoder = Decoder::new(std::io::Cursor::new(&file)).expect("readable");

        assert_eq!(
            decoder.get_tag_u8_vec(Tag::IccProfile).expect("ICC"),
            crate::icc::write(&image.space)
        );
        assert_eq!(
            decoder.get_tag_ascii_string(Tag::Make).expect("Make"),
            "Prism"
        );

        let at = decoder.get_tag_u64(Tag::ExifDirectory).expect("EXIF");
        let directory = decoder.read_directory(IfdPointer(at)).expect("EXIF IFD");
        let mut tags = decoder.read_directory_tags(&directory);
        let iso = tags.get_tag_u32(Tag::from_u16_exhaustive(ISO_SPEED));
        assert_eq!(iso.expect("ISO"), ISO);

        let at = decoder.get_tag_u64(Tag::GpsDirectory).expect("GPS");
        let directory = decoder.read_directory(IfdPointer(at)).expect("GPS IFD");
        let mut tags = decoder.read_directory_tags(&directory);
        let latitude = tags.get_tag(Tag::from_u16_exhaustive(GPS_LATITUDE));
        assert_eq!(
            latitude.expect("latitude"),
            Value::List(
                LATITUDE_DEGREES_MINUTES_SECONDS
                    .map(|(n, d)| Value::Rational(n, d))
                    .to_vec()
            )
        );
        let altitude_ref = tags.get_tag_u32(Tag::from_u16_exhaustive(GPS_ALTITUDE_REF));
        assert_eq!(altitude_ref.expect("altitude reference"), BELOW_SEA_LEVEL);
    }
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
    std::thread::scope(|threads| {
        for format in [ExportFormat::Tiff8, ExportFormat::Tiff16] {
            for (w, h) in [(1001, 1000), (340_000, 61), (1, 700_001)] {
                let exif = &exif;
                threads.spawn(move || assert_same_file(Size::new(w, h), format, Some(exif)));
            }
        }
    });
}
