use super::row_major;
use crate::geom::Size;
use crate::tiff_reader::{
    ByteOrder, HEADER_BYTES, IFD_COUNT_BYTES, IFD_ENTRY_BYTES, INLINE_VALUE_MAX_BYTES,
    NEXT_IFD_OFFSET_BYTES, STANDARD_MAGIC, field_type, tag,
};

pub(crate) const BITS_PER_SAMPLE: u16 = 258;
pub(crate) const COMPRESSION: u16 = 259;
pub(crate) const PHOTOMETRIC_INTERPRETATION: u16 = 262;
pub(crate) const STRIP_OFFSETS: u16 = 273;
pub(crate) const SAMPLES_PER_PIXEL: u16 = 277;
pub(crate) const ROWS_PER_STRIP: u16 = 278;
pub(crate) const STRIP_BYTE_COUNTS: u16 = 279;
pub(crate) const PLANAR_CONFIGURATION: u16 = 284;
pub(crate) const CFA_REPEAT_PATTERN_DIM: u16 = 33421;
pub(crate) const CFA_PATTERN: u16 = 33422;
pub(crate) const DNG_VERSION: u16 = 50706;
pub(crate) const BLACK_LEVEL: u16 = 50714;
pub(crate) const WHITE_LEVEL: u16 = 50717;
pub(crate) const REDUCED_RESOLUTION_IMAGE: u32 = 1;
const FULL_RESOLUTION_IMAGE: u32 = 0;
const UNCOMPRESSED: u16 = 1;
const JPEG_COMPRESSION: u16 = 7;
const PHOTOMETRIC_YCBCR: u16 = 6;
const PHOTOMETRIC_CFA: u16 = 32803;
const BYTE: u16 = 1;
const BYTES_PER_SENSOR_SAMPLE: u32 = 2;
const LEVEL_OF_BLACK: u16 = 64;
const SET_ONCE_THE_LAYOUT_IS_KNOWN: u32 = 0;
const ORDER: ByteOrder = ByteOrder::LittleEndian;

pub type TiffField = (u16, u16, u32, Vec<u8>);

fn shorts(tag: u16, values: &[u16]) -> TiffField {
    let bytes = values.iter().flat_map(|v| ORDER.u16_bytes(*v)).collect();
    (tag, field_type::SHORT, values.len() as u32, bytes)
}

fn long(tag: u16, value: u32) -> TiffField {
    (tag, field_type::LONG, 1, ORDER.u32_bytes(value).to_vec())
}

fn set_long(fields: &mut [TiffField], tag: u16, value: usize) {
    let field = (fields.iter_mut().find(|(t, ..)| *t == tag)).expect("the field to set is there");
    *field = long(tag, value as u32);
}

fn bytes_after_the_entries(value: &[u8]) -> usize {
    match value.len() {
        inline if inline <= INLINE_VALUE_MAX_BYTES => 0,
        outside => outside,
    }
}

fn ifd_bytes(fields: &[TiffField]) -> usize {
    let values: usize = (fields.iter())
        .map(|(.., value)| bytes_after_the_entries(value))
        .sum();
    IFD_COUNT_BYTES + fields.len() * IFD_ENTRY_BYTES + NEXT_IFD_OFFSET_BYTES + values
}

fn push_ifd(file: &mut Vec<u8>, mut fields: Vec<TiffField>) {
    let end = file.len() + ifd_bytes(&fields);
    fields.sort_by_key(|(tag, ..)| *tag);
    let mut values = Vec::new();
    let values_at =
        file.len() + IFD_COUNT_BYTES + fields.len() * IFD_ENTRY_BYTES + NEXT_IFD_OFFSET_BYTES;
    file.extend(ORDER.u16_bytes(fields.len() as u16));
    for (tag, kind, count, mut value) in fields {
        file.extend(ORDER.u16_bytes(tag));
        file.extend(ORDER.u16_bytes(kind));
        file.extend(ORDER.u32_bytes(count));
        if bytes_after_the_entries(&value) > 0 {
            file.extend(ORDER.u32_bytes((values_at + values.len()) as u32));
            values.append(&mut value);
        } else {
            value.resize(INLINE_VALUE_MAX_BYTES, 0);
            file.append(&mut value);
        }
    }
    file.extend([0; NEXT_IFD_OFFSET_BYTES]);
    file.append(&mut values);
    assert_eq!(file.len(), end, "the layout counted every byte of the IFD");
}

pub fn synthetic_dng(
    size: Size,
    orientation: u16,
    preview: Option<(Size, &[u8])>,
    more_fields: Vec<TiffField>,
    sensor: impl Fn(u32, u32) -> u16,
) -> Vec<u8> {
    let samples = row_major(size, sensor);
    let mut fields = vec![
        long(tag::NEW_SUBFILE_TYPE, FULL_RESOLUTION_IMAGE),
        long(tag::IMAGE_WIDTH, size.w),
        long(tag::IMAGE_LENGTH, size.h),
        shorts(BITS_PER_SAMPLE, &[16]),
        shorts(COMPRESSION, &[UNCOMPRESSED]),
        shorts(PHOTOMETRIC_INTERPRETATION, &[PHOTOMETRIC_CFA]),
        long(STRIP_OFFSETS, SET_ONCE_THE_LAYOUT_IS_KNOWN),
        shorts(tag::ORIENTATION, &[orientation]),
        shorts(SAMPLES_PER_PIXEL, &[1]),
        long(ROWS_PER_STRIP, size.h),
        long(STRIP_BYTE_COUNTS, size.w * size.h * BYTES_PER_SENSOR_SAMPLE),
        shorts(PLANAR_CONFIGURATION, &[1]),
        shorts(CFA_REPEAT_PATTERN_DIM, &[2, 2]),
        (CFA_PATTERN, BYTE, 4, vec![0, 1, 1, 2]),
        (DNG_VERSION, BYTE, 4, vec![1, 4, 0, 0]),
        shorts(BLACK_LEVEL, &[LEVEL_OF_BLACK]),
        long(WHITE_LEVEL, u16::MAX.into()),
    ];
    fields.extend(more_fields);
    if preview.is_some() {
        fields.push(long(tag::SUB_IFDS, SET_ONCE_THE_LAYOUT_IS_KNOWN));
    }
    let samples_at = HEADER_BYTES + ifd_bytes(&fields);
    set_long(&mut fields, STRIP_OFFSETS, samples_at);
    if preview.is_some() {
        let preview_at = samples_at + samples.len() * BYTES_PER_SENSOR_SAMPLE as usize;
        set_long(&mut fields, tag::SUB_IFDS, preview_at);
    }

    let mut file = ORDER.mark().to_vec();
    file.extend(ORDER.u16_bytes(STANDARD_MAGIC));
    file.extend(ORDER.u32_bytes(HEADER_BYTES as u32));
    push_ifd(&mut file, fields);
    file.extend(samples.iter().flat_map(|v| ORDER.u16_bytes(*v)));
    if let Some((size, jpeg)) = preview {
        push_jpeg_preview(&mut file, size, jpeg);
    }
    file
}

fn push_jpeg_preview(file: &mut Vec<u8>, size: Size, jpeg: &[u8]) {
    let mut fields = vec![
        long(tag::NEW_SUBFILE_TYPE, REDUCED_RESOLUTION_IMAGE),
        long(tag::IMAGE_WIDTH, size.w),
        long(tag::IMAGE_LENGTH, size.h),
        shorts(BITS_PER_SAMPLE, &[8, 8, 8]),
        shorts(COMPRESSION, &[JPEG_COMPRESSION]),
        shorts(PHOTOMETRIC_INTERPRETATION, &[PHOTOMETRIC_YCBCR]),
        long(STRIP_OFFSETS, SET_ONCE_THE_LAYOUT_IS_KNOWN),
        shorts(SAMPLES_PER_PIXEL, &[3]),
        long(ROWS_PER_STRIP, size.h),
        long(STRIP_BYTE_COUNTS, jpeg.len() as u32),
        shorts(PLANAR_CONFIGURATION, &[1]),
    ];
    let jpeg_at = file.len() + ifd_bytes(&fields);
    set_long(&mut fields, STRIP_OFFSETS, jpeg_at);
    push_ifd(file, fields);
    file.extend_from_slice(jpeg);
}
