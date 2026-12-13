pub(crate) mod marker {
    pub(crate) const PREFIX: u8 = 0xFF;
    pub(crate) const SOI: [u8; 2] = [PREFIX, 0xD8];
    pub(crate) const EOI_CODE: u8 = 0xD9;
    pub(crate) const SOS_CODE: u8 = 0xDA;
    pub(crate) const APP1_CODE: u8 = 0xE1;
    pub(crate) const SOF_BASELINE_CODE: u8 = 0xC0;
    pub(crate) const SOF_PROGRESSIVE_CODE: u8 = 0xC2;
}

mod frame_header {
    pub(super) const HEIGHT: std::ops::Range<usize> = 1..3;
    pub(super) const WIDTH: std::ops::Range<usize> = 3..5;
    pub(super) const COMPONENTS: usize = 5;
    pub(super) const COLOUR_COMPONENTS: u8 = 3;
}

const MARKER_BYTES: usize = 2;
const SEGMENT_LENGTH_FIELD_BYTES: usize = 2;
const MAX_SEGMENT_PAYLOAD: usize = u16::MAX as usize - SEGMENT_LENGTH_FIELD_BYTES;

pub(crate) const EXIF_APP1_HEADER: &[u8] = b"Exif\0\0";

#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    pub(crate) marker: u8,
    payload_start: usize,
    end: usize,
}

impl Segment {
    pub(crate) fn payload<'a>(&self, jpeg: &'a [u8]) -> &'a [u8] {
        &jpeg[self.payload_start..self.end]
    }
}

fn skip_fill_bytes(jpeg: &[u8], mut at: usize) -> usize {
    while jpeg.get(at) == Some(&marker::PREFIX) && jpeg.get(at + 1) == Some(&marker::PREFIX) {
        at += 1;
    }
    at
}

pub(crate) fn header_segments_before_sos(jpeg: &[u8]) -> impl Iterator<Item = Segment> + '_ {
    let mut at = if jpeg.starts_with(&marker::SOI) {
        MARKER_BYTES
    } else {
        jpeg.len()
    };
    std::iter::from_fn(move || {
        at = skip_fill_bytes(jpeg, at);
        let (&ff, &code) = (jpeg.get(at)?, jpeg.get(at + 1)?);
        if ff != marker::PREFIX || code == marker::SOS_CODE || code == marker::EOI_CODE {
            return None;
        }
        let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
        let end = (at + MARKER_BYTES)
            .checked_add(len)
            .filter(|&e| len >= SEGMENT_LENGTH_FIELD_BYTES && e <= jpeg.len())?;
        let seg = Segment {
            marker: code,
            payload_start: at + MARKER_BYTES + SEGMENT_LENGTH_FIELD_BYTES,
            end,
        };
        at = end;
        Some(seg)
    })
}

pub(crate) fn colour_frame_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    let frame = header_segments_before_sos(jpeg)
        .find(|s| (marker::SOF_BASELINE_CODE..=marker::SOF_PROGRESSIVE_CODE).contains(&s.marker))?;
    let header = frame.payload(jpeg);
    let be16 = |at: std::ops::Range<usize>| {
        Some(u16::from_be_bytes(header.get(at)?.try_into().ok()?) as u32)
    };
    let (width, height) = (be16(frame_header::WIDTH)?, be16(frame_header::HEIGHT)?);
    let colour = *header.get(frame_header::COMPONENTS)? == frame_header::COLOUR_COMPONENTS;
    (width > 0 && height > 0 && colour).then_some((width, height))
}

pub(crate) fn fits_exif_app1(tiff: &[u8]) -> bool {
    EXIF_APP1_HEADER.len() + tiff.len() <= MAX_SEGMENT_PAYLOAD
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn jpeg(w: u32, h: u32, exif: Option<&[u8]>) -> Vec<u8> {
        use image::ImageEncoder;
        let img =
            image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7) as u8, (y * 5) as u8, 90]));
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        if let Some(t) = exif {
            enc.set_exif_metadata(t.to_vec()).unwrap();
        }
        enc.encode_image(&img).unwrap();
        out
    }

    #[test]
    fn segments_are_walked_up_to_the_scan() {
        let tiff = crate::exif::tests::sample_tiff();
        let file = jpeg(8, 8, Some(&tiff));
        let segs: Vec<Segment> = header_segments_before_sos(&file).collect();
        assert!(segs.iter().all(|s| s.marker != marker::SOS_CODE));
        let exif = segs
            .iter()
            .find(|s| s.marker == marker::APP1_CODE)
            .expect("the EXIF APP1 segment");
        assert_eq!(&exif.payload(&file)[EXIF_APP1_HEADER.len()..], &tiff[..]);
        assert_eq!(header_segments_before_sos(b"not a jpeg").count(), 0);
        let mut cut = file.clone();
        cut.truncate(MARKER_BYTES + 3);
        assert_eq!(header_segments_before_sos(&cut).count(), 0);
    }

    #[test]
    fn exif_fits_an_app1_segment_up_to_its_16_bit_length() {
        let largest = MAX_SEGMENT_PAYLOAD - EXIF_APP1_HEADER.len();
        assert!(fits_exif_app1(&vec![0; largest]));
        assert!(!fits_exif_app1(&vec![0; largest + 1]));
    }
}
