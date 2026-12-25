use super::embedded_jpegs;
use crate::geom::Size;
use crate::orientation::size_once_upright;
use crate::tiff_reader::{Entry, TiffReader, field_type, tag};
use image::metadata::Orientation;

pub const SMALLEST_PREVIEW_WITH_THE_ASPECT_OF_ITS_RAW: u32 = 320;
const MAX_IFDS_SCANNED: usize = 16;

pub fn aspect_in_head(head: &[u8]) -> Option<f32> {
    aspect_of_an_embedded_jpeg(head).or_else(|| aspect_in_tiff_directories(head))
}

fn aspect_of_an_embedded_jpeg(head: &[u8]) -> Option<f32> {
    let (tiff, first) = TiffReader::new(head)?;
    let orientation = orientation_of(&tiff, &tiff.ifd(first)?.0)?;
    let preview = embedded_jpegs(head)
        .into_iter()
        .find(|j| j.size.long_edge() >= SMALLEST_PREVIEW_WITH_THE_ASPECT_OF_ITS_RAW)?;
    Some(upright_aspect(preview.size, orientation))
}

fn upright_aspect(stored: Size, exif_orientation: u16) -> f32 {
    let orientation = u8::try_from(exif_orientation)
        .ok()
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms);
    let upright = size_once_upright(stored, orientation);
    upright.w as f32 / upright.h as f32
}

fn orientation_of(t: &TiffReader<'_>, entries: &[Entry]) -> Option<u16> {
    let e = entries
        .iter()
        .find(|e| e.tag == tag::ORIENTATION && e.typ == field_type::SHORT)?;
    t.u16(e.value.start)
}

fn two_positive_f32s(t: &TiffReader<'_>, entries: &[Entry], tag: u16) -> Option<(f32, f32)> {
    let e = entries.iter().find(|e| e.tag == tag && e.count == 2)?;
    let pair = match e.typ {
        field_type::SHORT => (
            t.u16(e.value.start)? as f32,
            t.u16(e.value.start + 2)? as f32,
        ),
        field_type::LONG => (
            t.u32(e.value.start)? as f32,
            t.u32(e.value.start + 4)? as f32,
        ),
        field_type::RATIONAL => {
            let n0 = t.u32(e.value.start)?;
            let d0 = t.u32(e.value.start + 4)?;
            let n1 = t.u32(e.value.start + 8)?;
            let d1 = t.u32(e.value.start + 12)?;
            if d0 == 0 || d1 == 0 {
                return None;
            }
            (n0 as f32 / d0 as f32, n1 as f32 / d1 as f32)
        }
        _ => return None,
    };
    (pair.0 > 0.0 && pair.1 > 0.0).then_some(pair)
}

fn sub_ifd_offsets(t: &TiffReader<'_>, entries: &[Entry]) -> Vec<usize> {
    let Some(e) = entries
        .iter()
        .find(|e| e.tag == tag::SUB_IFDS && matches!(e.typ, field_type::LONG | field_type::IFD))
    else {
        return Vec::new();
    };
    let count = (e.count as usize).min(MAX_IFDS_SCANNED);
    (0..count)
        .filter_map(|i| t.u32(e.value.start + i * 4).map(|v| v as usize))
        .collect()
}

pub fn aspect_in_tiff_directories(file: &[u8]) -> Option<f32> {
    let (t, first) = TiffReader::new(file)?;
    let mut visited = Vec::with_capacity(MAX_IFDS_SCANNED);
    let mut queue = std::collections::VecDeque::from([first]);
    let mut root_orientation = None;
    let mut best_full: Option<(f32, f32, Option<u16>)> = None;
    let mut best_any: Option<(f32, f32, Option<u16>)> = None;
    let mut had_out_of_bounds_sub_ifd = false;
    while let Some(at) = queue.pop_front() {
        if visited.len() >= MAX_IFDS_SCANNED || visited.contains(&at) {
            continue;
        }
        visited.push(at);
        let Some((entries, next_ptr)) = t.ifd(at) else {
            continue;
        };
        let ori = orientation_of(&t, &entries);
        if at == first {
            root_orientation = ori;
        }
        for sub in sub_ifd_offsets(&t, &entries) {
            if sub >= file.len() {
                had_out_of_bounds_sub_ifd = true;
            } else {
                queue.push_back(sub);
            }
        }
        if let Some(next) = t.u32(next_ptr).filter(|&n| n != 0) {
            queue.push_back(next as usize);
        }
        let dims = two_positive_f32s(&t, &entries, tag::DEFAULT_CROP_SIZE).or_else(|| {
            let w = t.whole_number(&entries, tag::IMAGE_WIDTH)?;
            let h = t.whole_number(&entries, tag::IMAGE_LENGTH)?;
            (w > 0 && h > 0).then_some((w as f32, h as f32))
        });
        let Some((w, h)) = dims else {
            continue;
        };
        let area = w * h;
        if best_any.is_none_or(|(bw, bh, _)| area > bw * bh) {
            best_any = Some((w, h, ori));
        }
        if t.whole_number(&entries, tag::NEW_SUBFILE_TYPE) == Some(0)
            && best_full.is_none_or(|(bw, bh, _)| area > bw * bh)
        {
            best_full = Some((w, h, ori));
        }
    }
    let (w, h, ifd_ori) = match best_full {
        Some(full) => full,
        None if had_out_of_bounds_sub_ifd => return None,
        None => best_any?,
    };
    let orientation = root_orientation.or(ifd_ori).unwrap_or(1);
    Some(match orientation {
        5..=8 => h / w,
        _ => w / h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiff_reader::{ByteOrder, HEADER_BYTES, IFD_COUNT_BYTES, IFD_ENTRY_BYTES};

    fn tiff_of_longs(order: ByteOrder, fields: &[(u16, &[u32])]) -> Vec<u8> {
        let mut file = order.mark().to_vec();
        file.extend(order.u16_bytes(crate::tiff_reader::STANDARD_MAGIC));
        file.extend(order.u32_bytes(HEADER_BYTES as u32));
        file.extend(order.u16_bytes(fields.len() as u16));
        let mut values = Vec::new();
        let values_at = HEADER_BYTES + IFD_COUNT_BYTES + fields.len() * IFD_ENTRY_BYTES + 4;
        for (tag, numbers) in fields {
            file.extend(order.u16_bytes(*tag));
            file.extend(order.u16_bytes(field_type::LONG));
            file.extend(order.u32_bytes(numbers.len() as u32));
            match numbers {
                [number] => file.extend(order.u32_bytes(*number)),
                _ => {
                    file.extend(order.u32_bytes((values_at + values.len()) as u32));
                    values.extend(numbers.iter().flat_map(|n| order.u32_bytes(*n)));
                }
            }
        }
        file.extend(order.u32_bytes(0));
        file.extend(values);
        file
    }

    fn with_orientation(mut file: Vec<u8>, order: ByteOrder, orientation: u16) -> Vec<u8> {
        let at = HEADER_BYTES + IFD_COUNT_BYTES;
        file[at..at + 2].copy_from_slice(&order.u16_bytes(tag::ORIENTATION));
        file[at + 2..at + 4].copy_from_slice(&order.u16_bytes(field_type::SHORT));
        file[at + 8..at + 10].copy_from_slice(&order.u16_bytes(orientation));
        file
    }

    #[test]
    fn a_dng_without_previews_has_the_aspect_of_its_upright_crop() {
        const REPLACED_BY_THE_ORIENTATION: u16 = 0;
        let frame = [
            (REPLACED_BY_THE_ORIENTATION, &[0][..]),
            (tag::NEW_SUBFILE_TYPE, &[0]),
            (tag::IMAGE_WIDTH, &[4032]),
            (tag::IMAGE_LENGTH, &[3024]),
        ];
        let cropped = [&frame[..], &[(tag::DEFAULT_CROP_SIZE, &[4000, 2000][..])]].concat();
        for order in [ByteOrder::LittleEndian, ByteOrder::BigEndian] {
            for (orientation, of_the_frame, of_the_crop) in [
                (1, 4032.0 / 3024.0, 2.0),
                (3, 4032.0 / 3024.0, 2.0),
                (6, 3024.0 / 4032.0, 0.5),
                (8, 3024.0 / 4032.0, 0.5),
            ] {
                let aspect = |fields: &[(u16, &[u32])]| {
                    let dng = with_orientation(tiff_of_longs(order, fields), order, orientation);
                    aspect_in_head(&dng).unwrap()
                };
                assert_eq!(aspect(&frame), of_the_frame, "{order:?} {orientation}");
                assert_eq!(aspect(&cropped), of_the_crop, "{order:?} {orientation}");
            }
        }
    }
}
