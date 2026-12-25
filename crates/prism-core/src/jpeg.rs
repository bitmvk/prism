use crate::geom::Size;
use image::DynamicImage;
use image::metadata::Orientation;
use jpeg_decoder::PixelFormat;

pub mod marker {
    pub const PREFIX: u8 = 0xFF;
    pub const BASELINE_FRAME: u8 = 0xC0;
    pub const PROGRESSIVE_FRAME: u8 = 0xC2;
    pub const HUFFMAN_TABLES: u8 = 0xC4;
    pub const FIRST_RESTART: u8 = 0xD0;
    pub const START_OF_IMAGE: u8 = 0xD8;
    pub const END_OF_IMAGE: u8 = 0xD9;
    pub const START_OF_SCAN: u8 = 0xDA;
    pub const QUANTISATION_TABLES: u8 = 0xDB;
    pub const APP1: u8 = 0xE1;
    pub const STUFFED_ZERO: u8 = 0x00;
    pub const TEMPORARY: u8 = 0x01;
}

pub const START_OF_IMAGE: &[u8] = &[marker::PREFIX, marker::START_OF_IMAGE];
pub const START_OF_IMAGE_AND_NEXT_MARKER: &[u8] =
    &[marker::PREFIX, marker::START_OF_IMAGE, marker::PREFIX];
pub const MARKER_BYTES: usize = 2;
const SEGMENT_LENGTH_FIELD_BYTES: usize = 2;
const MAX_SEGMENT_PAYLOAD: usize = u16::MAX as usize - SEGMENT_LENGTH_FIELD_BYTES;
pub const EXIF_APP1_HEADER: &[u8] = b"Exif\0\0";

mod frame_header {
    pub(super) const HEIGHT: usize = 1;
    pub(super) const WIDTH: usize = 3;
    pub(super) const COMPONENTS: usize = 5;
    pub(super) const COLOUR_COMPONENTS: u8 = 3;
}

#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub marker: u8,
    payload_start: usize,
    end: usize,
}

impl Segment {
    pub fn payload<'a>(&self, jpeg: &'a [u8]) -> &'a [u8] {
        &jpeg[self.payload_start..self.end]
    }

    fn payload_as_far_as_the_file_goes<'a>(&self, jpeg: &'a [u8]) -> &'a [u8] {
        let end = self.end.min(jpeg.len());
        jpeg.get(self.payload_start..end).unwrap_or_default()
    }
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn skip_fill_bytes(jpeg: &[u8], mut at: usize) -> usize {
    while jpeg.get(at) == Some(&marker::PREFIX) && jpeg.get(at + 1) == Some(&marker::PREFIX) {
        at += 1;
    }
    at
}

fn segments_declared_before_the_scan(jpeg: &[u8]) -> impl Iterator<Item = Segment> + '_ {
    let mut at = if jpeg.starts_with(START_OF_IMAGE) {
        START_OF_IMAGE.len()
    } else {
        jpeg.len()
    };
    std::iter::from_fn(move || {
        at = skip_fill_bytes(jpeg, at);
        let (&prefix, &marker) = (jpeg.get(at)?, jpeg.get(at + 1)?);
        if prefix != marker::PREFIX
            || [marker::START_OF_SCAN, marker::END_OF_IMAGE].contains(&marker)
        {
            return None;
        }
        let length = be_u16(jpeg, at + MARKER_BYTES)? as usize;
        if length < SEGMENT_LENGTH_FIELD_BYTES {
            return None;
        }
        let payload_start = at + MARKER_BYTES + SEGMENT_LENGTH_FIELD_BYTES;
        at += MARKER_BYTES + length;
        Some(Segment {
            marker,
            payload_start,
            end: at,
        })
    })
}

pub fn header_segments_before_sos(jpeg: &[u8]) -> impl Iterator<Item = Segment> + '_ {
    segments_declared_before_the_scan(jpeg).take_while(|segment| segment.end <= jpeg.len())
}

fn no_colour_frame_can_follow(marker: u8) -> bool {
    let lossless_or_arithmetic_frame =
        matches!(marker, 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
    let restart_or_second_start =
        (marker::FIRST_RESTART..=marker::START_OF_IMAGE).contains(&marker);
    let lengthless_marker = matches!(marker, marker::STUFFED_ZERO | marker::TEMPORARY);
    lossless_or_arithmetic_frame || restart_or_second_start || lengthless_marker
}

pub(crate) fn colour_frame_size(jpeg: &[u8]) -> Option<Size> {
    let frame = segments_declared_before_the_scan(jpeg)
        .take_while(|segment| !no_colour_frame_can_follow(segment.marker))
        .find(|segment| {
            (marker::BASELINE_FRAME..=marker::PROGRESSIVE_FRAME).contains(&segment.marker)
        })?;
    let header = frame.payload_as_far_as_the_file_goes(jpeg);
    let width = be_u16(header, frame_header::WIDTH)?;
    let height = be_u16(header, frame_header::HEIGHT)?;
    let colour = *header.get(frame_header::COMPONENTS)? == frame_header::COLOUR_COMPONENTS;
    (width > 0 && height > 0 && colour).then_some(Size::new(width.into(), height.into()))
}

pub(crate) fn length_to_end_of_image(jpeg: &[u8]) -> Option<usize> {
    let mut at = START_OF_IMAGE.len();
    loop {
        at += memchr::memchr(marker::PREFIX, jpeg.get(at..)?)?;
        match *jpeg.get(at + 1)? {
            marker::PREFIX => at += 1,
            marker::END_OF_IMAGE => return Some(at + MARKER_BYTES),
            marker::STUFFED_ZERO
            | marker::TEMPORARY
            | marker::FIRST_RESTART..=marker::START_OF_IMAGE => at += MARKER_BYTES,
            _ => at += MARKER_BYTES + be_u16(jpeg, at + MARKER_BYTES)? as usize,
        }
    }
}

const MAX_DECODING_BUFFER_BYTES: usize = 512 << 20;

pub struct ScalableJpeg<'a> {
    decoder: jpeg_decoder::Decoder<&'a [u8]>,
    size: Size,
    format: PixelFormat,
}

impl<'a> ScalableJpeg<'a> {
    pub fn read(jpeg: &'a [u8]) -> Option<Self> {
        let mut decoder = jpeg_decoder::Decoder::new(jpeg);
        decoder.set_max_decoding_buffer_size(MAX_DECODING_BUFFER_BYTES);
        decoder.read_info().ok()?;
        let info = decoder.info()?;
        let scalable = matches!(info.pixel_format, PixelFormat::RGB24 | PixelFormat::L8);
        scalable.then(|| Self {
            decoder,
            size: Size::new(info.width.into(), info.height.into()),
            format: info.pixel_format,
        })
    }

    pub fn long_edge(&self) -> u32 {
        self.size.long_edge()
    }

    pub fn decode_at_least(mut self, long_edge: u32) -> Option<(DynamicImage, Orientation)> {
        let whole = u64::from(self.long_edge());
        let fit = |side: u32| {
            let fitted = (u64::from(side) * u64::from(long_edge)).div_ceil(whole);
            fitted.clamp(1, u64::from(side)) as u16
        };
        let (width, height) = (self.decoder)
            .scale(fit(self.size.w), fit(self.size.h))
            .ok()?;
        let pixels = self.decoder.decode().ok()?;
        let (width, height) = (u32::from(width), u32::from(height));
        let image = match self.format {
            PixelFormat::L8 => image::GrayImage::from_raw(width, height, pixels)?.into(),
            _ => image::RgbImage::from_raw(width, height, pixels)?.into(),
        };
        let orientation = (self.decoder.exif_data())
            .and_then(Orientation::from_exif_chunk)
            .unwrap_or(Orientation::NoTransforms);
        Some((image, orientation))
    }
}

pub fn fits_exif_app1(tiff: &[u8]) -> bool {
    EXIF_APP1_HEADER.len() + tiff.len() <= MAX_SEGMENT_PAYLOAD
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    const EXIF_TIFF: &[u8] = b"II*\0\x08\0\0\0\0\0\0\0\0\0";

    fn colour_jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        encoder.set_exif_metadata(EXIF_TIFF.to_vec()).unwrap();
        encoder
            .encode_image(&image::RgbImage::new(width, height))
            .unwrap();
        out
    }

    #[test]
    fn segments_are_walked_up_to_the_scan() {
        let file = colour_jpeg(8, 8);
        let segments: Vec<Segment> = header_segments_before_sos(&file).collect();
        assert!(segments.iter().all(|s| s.marker != marker::START_OF_SCAN));
        let exif = segments
            .iter()
            .find(|s| s.marker == marker::APP1)
            .expect("the EXIF APP1 segment");
        assert_eq!(&exif.payload(&file)[EXIF_APP1_HEADER.len()..], EXIF_TIFF);
        assert_eq!(header_segments_before_sos(b"not a jpeg").count(), 0);
    }

    #[test]
    fn segments_end_where_the_file_is_cut_short() {
        let file = colour_jpeg(8, 8);
        let ends: Vec<usize> = header_segments_before_sos(&file).map(|s| s.end).collect();
        assert!(ends.len() > 2);
        for cut in 0..=file.len() {
            assert_eq!(
                header_segments_before_sos(&file[..cut]).count(),
                ends.iter().filter(|&&end| end <= cut).count(),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn colour_frame_size_reads_the_frame_header_and_rejects_the_rest() {
        let colour = colour_jpeg(40, 24);
        assert_eq!(colour_frame_size(&colour), Some(Size::new(40, 24)));
        assert_eq!(
            colour_frame_size(&colour[..20]),
            None,
            "cut before its frame"
        );
        assert_eq!(colour_frame_size(b"\xFF\xD8\xFF\xE0\x00"), None);
        assert_eq!(colour_frame_size(b"not a jpeg"), None);
        let mut grey = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut grey)
            .encode_image(&image::GrayImage::new(40, 24))
            .unwrap();
        assert_eq!(colour_frame_size(&grey), None);
    }

    #[test]
    fn no_colour_frame_is_looked_for_after_a_lossless_or_arithmetic_one() {
        let colour_frame = [0xFF, 0xC0, 0, 11, 8, 0, 8, 0, 8, 3, 1, 0x11, 0];
        let after = |marker: u8| {
            let mut jpeg = vec![
                0xFF, 0xD8, 0xFF, marker, 0, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0,
            ];
            jpeg.extend_from_slice(&colour_frame);
            colour_frame_size(&jpeg)
        };
        for refused in [0xC3, 0xC5, 0xC9, 0xCB, 0xCF, 0xD0, 0xD8, 0x01] {
            assert_eq!(after(refused), None, "{refused:#x}");
        }
        for passed_over in [
            marker::HUFFMAN_TABLES,
            marker::QUANTISATION_TABLES,
            0xCC,
            0xE0,
        ] {
            assert_eq!(
                after(passed_over),
                Some(Size::new(8, 8)),
                "{passed_over:#x}"
            );
        }
    }

    #[test]
    fn exif_fits_an_app1_segment_up_to_its_16_bit_length() {
        let largest = MAX_SEGMENT_PAYLOAD - EXIF_APP1_HEADER.len();
        assert!(fits_exif_app1(&vec![0; largest]));
        assert!(!fits_exif_app1(&vec![0; largest + 1]));
    }
}
