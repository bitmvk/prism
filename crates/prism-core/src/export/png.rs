use super::{Codec, Metadata, embed_failed, encoder_failed};
use crate::error::Result;
use crate::geom::Size;
use std::ops::Range;

mod deflate;
mod filter;

const RGB_CHANNELS: usize = 3;
const BAND_TARGET_BYTES: usize = 1 << 20;

const SIGNATURE_LEN: usize = 8;
const CHUNK_LENGTH_LEN: usize = 4;
const CHUNK_NAME_LEN: usize = 4;
const CHUNK_CRC_LEN: usize = 4;
const CHUNK_FRAMING_LEN: usize = CHUNK_LENGTH_LEN + CHUNK_NAME_LEN + CHUNK_CRC_LEN;
const LONGEST_IMAGE_DATA_CHUNK: usize = (u32::MAX >> 1) as usize;
const DIMENSIONS_LEN: usize = 8;
const IMAGE_HEADER: [u8; CHUNK_NAME_LEN] = *b"IHDR";
const IMAGE_DATA: [u8; CHUNK_NAME_LEN] = *b"IDAT";
const IMAGE_END: [u8; CHUNK_NAME_LEN] = *b"IEND";

#[derive(Clone, Copy)]
pub(super) enum Samples<'a> {
    Eight(&'a [u8]),
    Sixteen(&'a [u16]),
}

impl<'a> Samples<'a> {
    fn len(self) -> usize {
        match self {
            Self::Eight(samples) => samples.len(),
            Self::Sixteen(samples) => samples.len(),
        }
    }

    fn bytes_per_sample(self) -> usize {
        match self {
            Self::Eight(_) => size_of::<u8>(),
            Self::Sixteen(_) => size_of::<u16>(),
        }
    }

    fn color_type(self) -> image::ExtendedColorType {
        match self {
            Self::Eight(_) => image::ExtendedColorType::Rgb8,
            Self::Sixteen(_) => image::ExtendedColorType::Rgb16,
        }
    }

    fn native_bytes(self) -> &'a [u8] {
        match self {
            Self::Eight(samples) => samples,
            Self::Sixteen(samples) => bytemuck::cast_slice(samples),
        }
    }

    fn copy_big_endian(self, first_sample: usize, out: &mut [u8]) {
        match self {
            Self::Eight(samples) => out.copy_from_slice(&samples[first_sample..][..out.len()]),
            Self::Sixteen(samples) => {
                let (pairs, _) = out.as_chunks_mut::<2>();
                for (pair, sample) in pairs.iter_mut().zip(&samples[first_sample..]) {
                    *pair = sample.to_be_bytes();
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Rows<'a> {
    samples: Samples<'a>,
    samples_per_row: usize,
    height: usize,
}

impl Rows<'_> {
    fn bytes_per_row(self) -> usize {
        self.samples_per_row * self.samples.bytes_per_sample()
    }

    fn filtered_len(self) -> usize {
        (self.bytes_per_row() + 1) * self.height
    }

    fn copy_row(self, y: usize, out: &mut [u8]) {
        self.samples.copy_big_endian(y * self.samples_per_row, out);
    }

    fn compressed_band(self, band: Range<usize>) -> deflate::Band {
        let bytes_per_pixel = RGB_CHANNELS * self.samples.bytes_per_sample();
        let mut above = vec![0; self.bytes_per_row()];
        if let Some(y) = band.start.checked_sub(1) {
            self.copy_row(y, &mut above);
        }
        let mut row = vec![0; self.bytes_per_row()];
        let mut filtered = vec![0; self.bytes_per_row() + 1];
        let mut compressed = deflate::Band::new();
        for y in band {
            self.copy_row(y, &mut row);
            let (filter_type, body) = filtered
                .split_first_mut()
                .expect("a filtered row starts with its filter type");
            *filter_type = filter::cheapest(bytes_per_pixel, &above, &row, body) as u8;
            compressed.push_row(&filtered);
            std::mem::swap(&mut above, &mut row);
        }
        compressed
    }

    fn compressed_bands(self) -> Vec<deflate::Band> {
        let rows_per_band = BAND_TARGET_BYTES.div_ceil(self.bytes_per_row());
        let mut bands: Vec<deflate::Band> = (0..self.height.div_ceil(rows_per_band))
            .map(|_| deflate::Band::new())
            .collect();
        crate::parallel::for_each_row_in_parallel(
            bands.iter_mut().collect(),
            rows_per_band * self.samples_per_row,
            |nth, slot| {
                let first = nth * rows_per_band;
                *slot = self.compressed_band(first..self.height.min(first + rows_per_band));
            },
        );
        bands
    }

    fn write_stored(self, out: &mut Vec<u8>) {
        const NO_FILTER: u8 = 0;
        let mut stream = deflate::StoredStream::new(out, self.filtered_len());
        let mut row = vec![0; self.bytes_per_row()];
        for y in 0..self.height {
            self.copy_row(y, &mut row);
            stream.write(&[NO_FILTER]);
            stream.write(&row);
        }
        stream.finish();
    }
}

pub(super) fn encode(
    samples: Samples,
    size: Size,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let (width, height) = (size.w as usize, size.h as usize);
    assert_eq!(
        samples.len(),
        width * height * RGB_CHANNELS,
        "an RGB buffer holds three samples a pixel"
    );
    let rows = Rows {
        samples,
        samples_per_row: width * RGB_CHANNELS,
        height,
    };
    let header = header_as_the_image_crate_writes_it(samples, size, icc, exif)?;

    let bands = rows.compressed_bands();
    let compressed_len = deflate::compressed_len(&bands);
    let raw_len = rows.filtered_len();
    let worth_compressing =
        compressed_len <= deflate::longest_compressed_len_worth_keeping(raw_len);
    let data_len = if worth_compressing {
        compressed_len
    } else {
        deflate::stored_len(raw_len)
    };
    if data_len > LONGEST_IMAGE_DATA_CHUNK {
        drop(bands);
        return image_crate_png(samples, size, icc, exif);
    }

    let mut file = header;
    file.reserve_exact(data_len + 2 * CHUNK_FRAMING_LEN);
    let data_chunk_at = open_chunk(&mut file, IMAGE_DATA);
    if worth_compressing {
        file = deflate::append_compressed(file, bands);
    } else {
        drop(bands);
        rows.write_stored(&mut file);
    }
    close_chunk(&mut file, data_chunk_at);
    let end_chunk_at = open_chunk(&mut file, IMAGE_END);
    close_chunk(&mut file, end_chunk_at);
    Ok(file)
}

fn open_chunk(file: &mut Vec<u8>, name: [u8; CHUNK_NAME_LEN]) -> usize {
    let at = file.len();
    file.extend_from_slice(&[0; CHUNK_LENGTH_LEN]);
    file.extend_from_slice(&name);
    at
}

fn close_chunk(file: &mut Vec<u8>, at: usize) {
    let name_at = at + CHUNK_LENGTH_LEN;
    let data_len = file.len() - name_at - CHUNK_NAME_LEN;
    file[at..name_at].copy_from_slice(&(data_len as u32).to_be_bytes());
    let crc = crc32fast::hash(&file[name_at..]);
    file.extend_from_slice(&crc.to_be_bytes());
}

fn header_as_the_image_crate_writes_it(
    samples: Samples,
    size: Size,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let one_by_one = Size::new(1, 1);
    let black_pixel = [0u16; RGB_CHANNELS];
    let black_pixel = match samples {
        Samples::Eight(_) => Samples::Eight(&[0; RGB_CHANNELS]),
        Samples::Sixteen(_) => Samples::Sixteen(&black_pixel),
    };
    let mut file = image_crate_png(black_pixel, one_by_one, icc, exif)?;

    let mut at = SIGNATURE_LEN;
    while file[at + CHUNK_LENGTH_LEN..][..CHUNK_NAME_LEN] != IMAGE_DATA {
        let length = file[at..][..CHUNK_LENGTH_LEN]
            .try_into()
            .expect("a chunk starts with its length");
        at += CHUNK_FRAMING_LEN + u32::from_be_bytes(length) as usize;
    }
    file.truncate(at);

    let name_at = SIGNATURE_LEN + CHUNK_LENGTH_LEN;
    let dimensions_at = name_at + CHUNK_NAME_LEN;
    assert_eq!(
        file[name_at..dimensions_at],
        IMAGE_HEADER,
        "the image header is the first chunk"
    );
    file[dimensions_at..][..4].copy_from_slice(&size.w.to_be_bytes());
    file[dimensions_at + 4..][..DIMENSIONS_LEN - 4].copy_from_slice(&size.h.to_be_bytes());
    let data_len = u32::from_be_bytes(
        file[SIGNATURE_LEN..name_at]
            .try_into()
            .expect("four bytes of length"),
    ) as usize;
    let crc_at = dimensions_at + data_len;
    let crc = crc32fast::hash(&file[name_at..crc_at]);
    file[crc_at..][..CHUNK_CRC_LEN].copy_from_slice(&crc.to_be_bytes());
    Ok(file)
}

fn image_crate_png(
    samples: Samples,
    size: Size,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
    if let Some(icc) = icc {
        encoder
            .set_icc_profile(icc.to_vec())
            .map_err(|e| embed_failed(Codec::Image, Metadata::Icc)(&e))?;
    }
    if let Some(exif) = exif {
        encoder
            .set_exif_metadata(exif.to_vec())
            .map_err(|e| embed_failed(Codec::Image, Metadata::Exif)(&e))?;
    }
    encoder
        .write_image(samples.native_bytes(), size.w, size.h, samples.color_type())
        .map_err(|e| encoder_failed(Codec::Image)(&e))?;
    Ok(out)
}

#[cfg(test)]
mod tests;
