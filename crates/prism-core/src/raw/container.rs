const JPEG_START: &[u8] = b"\xFF\xD8\xFF";
const JPEG_WITH_LEADING_EXIF: &[u8] = b"\xFF\xD8\xFF\xE1";
const MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS: &[u8] = b"Konica Minolta Photo Imaging, Inc.";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const OPEN_EXR_MAGIC: &[u8] = b"\x76\x2f\x31\x01";
const ISO_FILE_TYPE_BOX: &[u8] = b"ftyp";
const BRAND_OF_A_RAW_ISO_FILE: &[u8] = b"crx ";
const MAJOR_BRAND_AT: usize = 8;

pub(super) fn rules_out_raw(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_SIGNATURE)
        || bytes.starts_with(OPEN_EXR_MAGIC)
        || is_webp(bytes)
        || is_picture_jpeg(bytes)
        || is_iso_file_without_the_raw_brand(bytes)
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
}

fn is_picture_jpeg(bytes: &[u8]) -> bool {
    let could_hold_a_raw = leading_exif_segment(bytes)
        .is_some_and(|exif| memchr::memmem::find(exif, MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS).is_some());
    bytes.starts_with(JPEG_START) && !could_hold_a_raw
}

fn leading_exif_segment(bytes: &[u8]) -> Option<&[u8]> {
    let segment = bytes.strip_prefix(JPEG_WITH_LEADING_EXIF)?;
    let length = u16::from_be_bytes(*segment.first_chunk()?) as usize;
    Some(&segment[..length.min(segment.len())])
}

fn is_iso_file_without_the_raw_brand(bytes: &[u8]) -> bool {
    if bytes.get(4..8) != Some(ISO_FILE_TYPE_BOX) {
        return false;
    }
    let Some(length) = bytes.first_chunk().map(|n| u32::from_be_bytes(*n) as usize) else {
        return false;
    };
    let Some(brands) = bytes.get(MAJOR_BRAND_AT..length) else {
        return false;
    };
    !brands.is_empty()
        && brands
            .chunks(BRAND_OF_A_RAW_ISO_FILE.len())
            .all(|brand| brand != BRAND_OF_A_RAW_ISO_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::rawsource::RawSource;
    use std::sync::Arc;

    fn padded(head: &[u8]) -> Vec<u8> {
        let mut bytes = head.to_vec();
        bytes.resize(4096, 0);
        bytes
    }

    fn iso_file(brands: &[&[u8; 4]]) -> Vec<u8> {
        let (major, compatible) = brands.split_first().expect("a major brand");
        let length = 16 + 4 * compatible.len();
        let mut bytes = (length as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(ISO_FILE_TYPE_BOX);
        bytes.extend_from_slice(*major);
        bytes.extend_from_slice(&[0; 4]);
        compatible.iter().for_each(|b| bytes.extend_from_slice(*b));
        padded(&bytes)
    }

    fn exif_jpeg_made_by(make: &[u8]) -> Vec<u8> {
        let mut bytes = JPEG_WITH_LEADING_EXIF.to_vec();
        bytes.extend_from_slice(b"\x00\x60Exif\0\0II*\0\x08\0\0\0");
        bytes.extend_from_slice(make);
        padded(&bytes)
    }

    #[test]
    fn a_maker_named_only_after_the_exif_segment_leaves_a_jpeg_a_picture() {
        let mut bytes = exif_jpeg_made_by(b"Canon\0");
        bytes.extend_from_slice(MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS);
        assert!(rules_out_raw(&bytes));
        let source = RawSource::new_from_shared_vec(Arc::new(bytes));
        assert!(rawler::get_decoder(&source).is_err(), "rawler refuses it");
    }

    #[test]
    fn an_exif_segment_cut_off_by_the_end_of_the_file_is_read_as_far_as_it_goes() {
        let whole = exif_jpeg_made_by(MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS);
        let up_to_the_make = memchr::memmem::find(&whole, MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS)
            .expect("the make")
            + MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS.len();
        assert!(!rules_out_raw(&whole[..up_to_the_make]));
        assert!(rules_out_raw(JPEG_WITH_LEADING_EXIF));
    }

    #[test]
    fn every_signature_rawler_dispatches_on_is_left_to_rawler() {
        let signatures: [(&str, Vec<u8>); 13] = [
            ("little-endian TIFF, DNG and most makers", padded(b"II*\0")),
            ("big-endian TIFF", padded(b"MM\0*")),
            ("ORF IIRO", padded(b"IIRO")),
            ("ORF IIRS", padded(b"IIRS")),
            ("ORF MMOR", padded(b"MMOR")),
            ("RW2", padded(b"IIU\0")),
            ("CRW", padded(b"II\x1a\0\0\0HEAPCCDR")),
            ("RAF", padded(b"FUJIFILMCCD-RAW ")),
            ("ARI", padded(b"ARRI")),
            ("QTK 100", padded(b"qktk")),
            ("QTK 150 and 200", padded(b"qktn")),
            ("X3F", padded(b"FOVb")),
            ("MRW", padded(b"\0MRM")),
        ];
        for (name, bytes) in signatures {
            assert!(!rules_out_raw(&bytes), "{name}");
        }
        assert!(
            !rules_out_raw(&iso_file(&[b"crx ", b"crx ", b"isom"])),
            "CR3"
        );
        assert!(
            !rules_out_raw(&exif_jpeg_made_by(MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS)),
            "Konica Minolta JPEG"
        );
    }

    #[test]
    fn a_headerless_dump_is_left_to_rawler() {
        for head in [&[0u8; 8][..], &[0xFF; 8], &[0x12, 0x34, 0x56, 0x78]] {
            assert!(!rules_out_raw(&padded(head)), "{head:?}");
        }
    }

    #[test]
    fn a_header_too_short_to_judge_is_left_to_rawler() {
        for head in [&b""[..], b"\xFF\xD8", b"\x00\x00\x00\x18ftyp", b"RIFF"] {
            assert!(!rules_out_raw(head), "{head:?}");
        }
    }

    #[test]
    fn picture_containers_are_ruled_out_and_rawler_refuses_them_too() {
        let pictures: [(&str, Vec<u8>); 7] = [
            ("PNG", padded(PNG_SIGNATURE)),
            ("JFIF JPEG", padded(b"\xFF\xD8\xFF\xE0\x00\x10JFIF\0")),
            ("EXIF JPEG", exif_jpeg_made_by(b"Canon\0")),
            ("OpenEXR", padded(OPEN_EXR_MAGIC)),
            ("WebP", padded(b"RIFF\0\0\0\0WEBP")),
            ("HEIC", iso_file(&[b"heic", b"mif1", b"heic"])),
            ("AVIF", iso_file(&[b"avif", b"mif1", b"miaf"])),
        ];
        for (name, bytes) in pictures {
            assert!(rules_out_raw(&bytes), "{name}");
            let source = RawSource::new_from_shared_vec(Arc::new(bytes));
            assert!(rawler::get_decoder(&source).is_err(), "{name}");
        }
    }
}
