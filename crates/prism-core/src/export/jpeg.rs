use super::{Codec, Metadata, embed_failed, encoder_failed};
use crate::error::Result;
use crate::geom::Size;

mod dct;
mod entropy;

use entropy::{BitRun, HuffmanTable, ScanStream};

const BLOCK_SIDE: usize = 8;
const BLOCK_LEN: usize = BLOCK_SIDE * BLOCK_SIDE;
const RGB_CHANNELS: usize = 3;
const COMPONENTS: usize = 3;
const COMPONENT_TABLE: [usize; COMPONENTS] = [0, 1, 1];
const TABLES: usize = 2;

const MARKER_PREFIX: u8 = 0xFF;
const START_OF_FRAME: u8 = 0xC0;
const HUFFMAN_TABLES: u8 = 0xC4;
const END_OF_IMAGE: u8 = 0xD9;
const START_OF_SCAN: u8 = 0xDA;
const QUANTISATION_TABLES: u8 = 0xDB;
const MARKER_LEN: usize = 2;
const FRAME_HEIGHT_AFTER_MARKER: usize = 5;
const HUFFMAN_AC_CLASS: u8 = 1;
const HUFFMAN_CODE_LENGTHS: usize = 16;

#[rustfmt::skip]
const ZIGZAG_TO_NATURAL: [usize; BLOCK_LEN] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

type Block = [i32; BLOCK_LEN];

pub(super) fn encode(
    rgb: &[u8],
    size: Size,
    quality: u8,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let largest_side = u32::from(u16::MAX);
    if size.w > largest_side || size.h > largest_side {
        return image_crate_jpeg(rgb, size, quality, icc, exif);
    }
    let (width, height) = (size.w as usize, size.h as usize);
    assert_eq!(
        rgb.len(),
        width * height * RGB_CHANNELS,
        "an 8-bit RGB buffer holds three bytes a pixel"
    );
    let Header {
        mut bytes,
        frame_at,
        tables,
    } = Header::as_the_image_crate_writes_it(quality, icc, exif)?;
    let height_at = frame_at + FRAME_HEIGHT_AFTER_MARKER;
    bytes[height_at..height_at + 2].copy_from_slice(&(size.h as u16).to_be_bytes());
    bytes[height_at + 2..height_at + 4].copy_from_slice(&(size.w as u16).to_be_bytes());

    let image = Pixels { rgb, width, height };
    let mut mcu_rows = vec![BitRun::default(); height.div_ceil(BLOCK_SIDE)];
    let samples_per_mcu_row = width * BLOCK_SIDE * RGB_CHANNELS;
    crate::parallel::for_each_row_in_parallel(
        mcu_rows.iter_mut().collect(),
        samples_per_mcu_row,
        |row, run| *run = image.entropy_coded_mcu_row(row, &tables),
    );

    let mut scan = ScanStream::after(bytes, mcu_rows.iter().map(BitRun::byte_len).sum());
    mcu_rows.into_iter().for_each(|run| scan.append(&run));
    let mut file = scan.finish();
    file.extend_from_slice(&[MARKER_PREFIX, END_OF_IMAGE]);
    Ok(file)
}

fn image_crate_jpeg(
    rgb: &[u8],
    size: Size,
    quality: u8,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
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
        .write_image(rgb, size.w, size.h, image::ExtendedColorType::Rgb8)
        .map_err(|e| encoder_failed(Codec::Image)(&e))?;
    Ok(out)
}

struct ComponentTables {
    quantisation: [u8; BLOCK_LEN],
    dc: HuffmanTable,
    ac: HuffmanTable,
}

impl ComponentTables {
    fn empty() -> Self {
        Self {
            quantisation: [0; BLOCK_LEN],
            dc: HuffmanTable::empty(),
            ac: HuffmanTable::empty(),
        }
    }
}

struct Header {
    bytes: Vec<u8>,
    frame_at: usize,
    tables: [ComponentTables; TABLES],
}

impl Header {
    fn as_the_image_crate_writes_it(
        quality: u8,
        icc: Option<&[u8]>,
        exif: Option<&[u8]>,
    ) -> Result<Header> {
        let one_black_pixel = [0; RGB_CHANNELS];
        let one_by_one = Size::new(1, 1);
        let bare = image_crate_jpeg(&one_black_pixel, one_by_one, quality, None, None)?;
        let mut tables = [ComponentTables::empty(), ComponentTables::empty()];
        let mut frame_at = None;
        let mut at = MARKER_LEN;
        let scan_data_at = loop {
            assert_eq!(bare[at], MARKER_PREFIX, "a segment starts with a marker");
            let marker = bare[at + 1];
            let len = usize::from(u16::from_be_bytes([bare[at + 2], bare[at + 3]]));
            let end = at + MARKER_LEN + len;
            let payload = &bare[at + MARKER_LEN + 2..end];
            match marker {
                START_OF_FRAME => frame_at = Some(at),
                QUANTISATION_TABLES => {
                    let table = &mut tables[usize::from(payload[0])].quantisation;
                    for (&natural, &value) in ZIGZAG_TO_NATURAL.iter().zip(&payload[1..]) {
                        table[natural] = value;
                    }
                }
                HUFFMAN_TABLES => {
                    let (class, destination) = (payload[0] >> 4, payload[0] & 0x0F);
                    let (lengths, symbols) = payload[1..].split_at(HUFFMAN_CODE_LENGTHS);
                    let table = &mut tables[usize::from(destination)];
                    let slot = if class == HUFFMAN_AC_CLASS {
                        &mut table.ac
                    } else {
                        &mut table.dc
                    };
                    *slot = HuffmanTable::canonical(lengths, symbols);
                }
                START_OF_SCAN => break end,
                _ => {}
            }
            at = end;
        };
        let frame_at = frame_at.expect("a frame header precedes the scan");

        let mut bytes = image_crate_jpeg(&one_black_pixel, one_by_one, quality, icc, exif)?;
        let scan_data_and_end = bare.len() - scan_data_at;
        bytes.truncate(bytes.len() - scan_data_and_end);
        let frame_to_scan_data = scan_data_at - frame_at;
        Ok(Header {
            frame_at: bytes.len() - frame_to_scan_data,
            bytes,
            tables,
        })
    }
}

#[derive(Clone, Copy)]
struct Pixels<'a> {
    rgb: &'a [u8],
    width: usize,
    height: usize,
}

impl Pixels<'_> {
    fn entropy_coded_mcu_row(self, row: usize, tables: &[ComponentTables; TABLES]) -> BitRun {
        let columns = self.width.div_ceil(BLOCK_SIDE);
        let mut dc_predictions = match row.checked_sub(1) {
            Some(row_above) => self
                .quantised_mcu(columns - 1, row_above, tables)
                .map(|block| block[0]),
            None => [0; COMPONENTS],
        };
        let mut run = BitRun::default();
        for column in 0..columns {
            let blocks = self.quantised_mcu(column, row, tables);
            for (component, block) in blocks.iter().enumerate() {
                let tables = &tables[COMPONENT_TABLE[component]];
                run.push_block(block, dc_predictions[component], &tables.dc, &tables.ac);
                dc_predictions[component] = block[0];
            }
        }
        run
    }

    fn quantised_mcu(
        self,
        column: usize,
        row: usize,
        tables: &[ComponentTables; TABLES],
    ) -> [Block; COMPONENTS] {
        let samples = self.ycbcr_mcu(column, row);
        std::array::from_fn(|component| {
            let quantisation = &tables[COMPONENT_TABLE[component]].quantisation;
            let mut block = dct::forward(&samples[component]);
            for (coefficient, &step) in block.iter_mut().zip(quantisation) {
                *coefficient = quantise(*coefficient, step);
            }
            block
        })
    }

    fn ycbcr_mcu(self, column: usize, row: usize) -> [[u8; BLOCK_LEN]; COMPONENTS] {
        let mut planes = [[0; BLOCK_LEN]; COMPONENTS];
        let (pixels, _) = self.rgb.as_chunks::<RGB_CHANNELS>();
        let [luma, blue, red] = &mut planes;
        let left = column * BLOCK_SIDE;
        for y in 0..BLOCK_SIDE {
            let source_y = (row * BLOCK_SIDE + y).min(self.height - 1);
            let line = &pixels[source_y * self.width..][..self.width];
            let across: [[u8; RGB_CHANNELS]; BLOCK_SIDE] = match line[left..].first_chunk() {
                Some(inside) => *inside,
                None => std::array::from_fn(|x| line[(left + x).min(self.width - 1)]),
            };
            for (x, pixel) in across.into_iter().enumerate() {
                let at = y * BLOCK_SIDE + x;
                [luma[at], blue[at], red[at]] = ycbcr(pixel);
            }
        }
        planes
    }
}

fn ycbcr([r, g, b]: [u8; RGB_CHANNELS]) -> [u8; COMPONENTS] {
    const FRACTION_BITS: u32 = 16;
    const HALF_ROUNDED_DOWN: i32 = (1 << (FRACTION_BITS - 1)) - 1;
    const CHROMA_BIAS: i32 = (128 << FRACTION_BITS) + HALF_ROUNDED_DOWN;
    const LUMA: [i32; 3] = [19595, 38469, 7471];
    const BLUE_DIFFERENCE: [i32; 3] = [-11059, -21709, 32768];
    const RED_DIFFERENCE: [i32; 3] = [32768, -27439, -5329];
    let weigh = |[wr, wg, wb]: [i32; 3], bias: i32| {
        ((wr * i32::from(r) + wg * i32::from(g) + wb * i32::from(b) + bias) >> FRACTION_BITS) as u8
    };
    [
        weigh(LUMA, HALF_ROUNDED_DOWN),
        weigh(BLUE_DIFFERENCE, CHROMA_BIAS),
        weigh(RED_DIFFERENCE, CHROMA_BIAS),
    ]
}

fn quantise(coefficient: i32, step: u8) -> i32 {
    const FDCT_OUTPUT_SCALE: i32 = 8;
    let steps = (coefficient / FDCT_OUTPUT_SCALE) as f32 / f32::from(step);
    (steps + 0.5_f32.copysign(steps)) as i32
}

#[cfg(test)]
mod tests;
