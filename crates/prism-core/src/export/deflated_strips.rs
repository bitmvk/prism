use super::{Codec, encoder_failed};
use crate::error::Result;
use crate::geom::Size;
use std::io::{Seek, Write};
use tiff::encoder::colortype::ColorType;
use tiff::encoder::compression::{CompressionAlgorithm, Deflate, DeflateLevel};
use tiff::encoder::{DirectoryEncoder, Rational, TiffEncoder, TiffKindStandard};
use tiff::tags::{CompressionMethod, Predictor, ResolutionUnit, Tag};

const STRIP_TARGET_BYTES: u64 = 1_000_000;
const STRIPS_IN_FLIGHT_PER_THREAD: usize = 2;

pub(super) const LEVEL: DeflateLevel = DeflateLevel::Balanced;

pub(super) fn write_image<C, W>(
    encoder: &mut TiffEncoder<W>,
    size: Size,
    samples: &[C::Inner],
    write_extra_tags: impl FnOnce(&mut DirectoryEncoder<'_, W, TiffKindStandard>) -> Result<()>,
) -> Result<()>
where
    C: ColorType,
    C::Inner: bytemuck::Pod + Sync,
    W: Write + Seek,
{
    let failed = |e: tiff::TiffError| encoder_failed(Codec::Tiff)(&e);
    let channels = C::BITS_PER_SAMPLE.len();
    let row_samples = size.w as usize * channels;
    let row_bytes = (row_samples * size_of::<C::Inner>()) as u64;
    let rows_per_strip = STRIP_TARGET_BYTES.div_ceil(row_bytes);

    let mut directory = encoder.image_directory().map_err(failed)?;
    let unit_resolution = || Rational { n: 1, d: 1 };
    (|| -> tiff::TiffResult<()> {
        directory.write_tag(Tag::ImageWidth, size.w)?;
        directory.write_tag(Tag::ImageLength, size.h)?;
        directory.write_tag(Tag::Compression, CompressionMethod::Deflate.to_u16())?;
        directory.write_tag(Tag::Predictor, Predictor::Horizontal.to_u16())?;
        directory.write_tag(Tag::PhotometricInterpretation, C::TIFF_VALUE.to_u16())?;
        directory.write_tag(Tag::RowsPerStrip, u32::try_from(rows_per_strip)?)?;
        directory.write_tag(Tag::SamplesPerPixel, u16::try_from(channels)?)?;
        directory.write_tag(Tag::XResolution, unit_resolution())?;
        directory.write_tag(Tag::YResolution, unit_resolution())?;
        directory.write_tag(Tag::ResolutionUnit, ResolutionUnit::None.to_u16())
    })()
    .map_err(failed)?;
    write_extra_tags(&mut directory)?;

    let strip_samples = row_samples * rows_per_strip as usize;
    let strips: Vec<&[C::Inner]> = samples[..row_samples * size.h as usize]
        .chunks(strip_samples)
        .collect();
    let strips_in_flight =
        std::thread::available_parallelism().map_or(1, |n| n.get()) * STRIPS_IN_FLIGHT_PER_THREAD;
    let mut offsets = Vec::with_capacity(strips.len());
    let mut byte_counts = Vec::with_capacity(strips.len());
    for batch in strips.chunks(strips_in_flight) {
        let mut deflated: Vec<std::io::Result<Vec<u8>>> =
            batch.iter().map(|_| Ok(Vec::new())).collect();
        crate::parallel::for_each_row_in_parallel(
            deflated.iter_mut().zip(batch).collect(),
            strip_samples,
            |_, (slot, strip)| *slot = predicted_and_deflated::<C>(strip, row_samples),
        );
        for strip in deflated {
            (|| -> tiff::TiffResult<()> {
                let strip = strip?;
                offsets.push(u32::try_from(directory.write_data(strip.as_slice())?)?);
                byte_counts.push(u32::try_from(strip.len())?);
                Ok(())
            })()
            .map_err(failed)?;
        }
    }

    (|| -> tiff::TiffResult<()> {
        directory.write_tag(Tag::BitsPerSample, C::BITS_PER_SAMPLE)?;
        let formats: Vec<u16> = C::SAMPLE_FORMAT.iter().map(|f| f.to_u16()).collect();
        directory.write_tag(Tag::SampleFormat, formats.as_slice())?;
        directory.write_tag(Tag::StripOffsets, offsets.as_slice())?;
        directory.write_tag(Tag::StripByteCounts, byte_counts.as_slice())?;
        directory.finish()
    })()
    .map_err(failed)
}

fn predicted_and_deflated<C>(strip: &[C::Inner], row_samples: usize) -> std::io::Result<Vec<u8>>
where
    C: ColorType,
    C::Inner: bytemuck::Pod,
{
    let mut predicted = Vec::with_capacity(strip.len());
    for row in strip.chunks_exact(row_samples) {
        C::horizontal_predict(row, &mut predicted);
    }
    let mut deflated = Vec::new();
    Deflate::with_level(LEVEL).write_to(&mut deflated, bytemuck::cast_slice(&predicted))?;
    Ok(deflated)
}

#[cfg(test)]
mod tests;
