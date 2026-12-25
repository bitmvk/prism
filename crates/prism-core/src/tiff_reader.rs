use std::ops::Range;

pub mod tag {
    pub const NEW_SUBFILE_TYPE: u16 = 0x00FE;
    pub const IMAGE_WIDTH: u16 = 0x0100;
    pub const IMAGE_LENGTH: u16 = 0x0101;
    pub const IMAGE_DESCRIPTION: u16 = 0x010E;
    pub const MAKE: u16 = 0x010F;
    pub const MODEL: u16 = 0x0110;
    pub const ORIENTATION: u16 = 0x0112;
    pub const X_RESOLUTION: u16 = 0x011A;
    pub const Y_RESOLUTION: u16 = 0x011B;
    pub const RESOLUTION_UNIT: u16 = 0x0128;
    pub const SOFTWARE: u16 = 0x0131;
    pub const DATE_TIME: u16 = 0x0132;
    pub const ARTIST: u16 = 0x013B;
    pub const SUB_IFDS: u16 = 0x014A;
    pub const THUMB_OFFSET: u16 = 0x0201;
    pub const THUMB_LENGTH: u16 = 0x0202;
    pub const COPYRIGHT: u16 = 0x8298;
    pub const EXPOSURE_TIME: u16 = 0x829A;
    pub const F_NUMBER: u16 = 0x829D;
    pub const EXIF_IFD: u16 = 0x8769;
    pub const GPS_IFD: u16 = 0x8825;
    pub const ISO: u16 = 0x8827;
    pub const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub const FOCAL_LENGTH: u16 = 0x920A;
    pub const MAKER_NOTE: u16 = 0x927C;
    pub const PIXEL_X: u16 = 0xA002;
    pub const PIXEL_Y: u16 = 0xA003;
    pub const INTEROP_IFD: u16 = 0xA005;
    pub const LENS_MODEL: u16 = 0xA434;
    pub const DEFAULT_CROP_SIZE: u16 = 0xC620;
}

pub mod field_type {
    pub const SHORT: u16 = 3;
    pub const LONG: u16 = 4;
    pub const RATIONAL: u16 = 5;
    pub const UNDEFINED: u16 = 7;
    pub const SIGNED_RATIONAL: u16 = 10;
    pub const IFD: u16 = 13;
}

pub const STANDARD_MAGIC: u16 = 42;
const OLYMPUS_RO_MAGIC: u16 = 0x4F52;
const OLYMPUS_SR_MAGIC: u16 = 0x5352;
const PANASONIC_RW2_MAGIC: u16 = 0x55;

pub const HEADER_BYTES: usize = 8;
pub const IFD_COUNT_BYTES: usize = 2;
pub const IFD_ENTRY_BYTES: usize = 12;
pub const NEXT_IFD_OFFSET_BYTES: usize = 4;
pub const INLINE_VALUE_MAX_BYTES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    LittleEndian,
    BigEndian,
}

impl ByteOrder {
    pub const OF_THIS_MACHINE: Self = match cfg!(target_endian = "little") {
        true => Self::LittleEndian,
        false => Self::BigEndian,
    };

    pub fn of_mark(mark: &[u8]) -> Option<Self> {
        [Self::LittleEndian, Self::BigEndian]
            .into_iter()
            .find(|order| order.mark() == mark)
    }

    pub fn mark(self) -> &'static [u8] {
        match self {
            Self::LittleEndian => b"II",
            Self::BigEndian => b"MM",
        }
    }

    pub fn u16_bytes(self, v: u16) -> [u8; 2] {
        match self {
            Self::LittleEndian => v.to_le_bytes(),
            Self::BigEndian => v.to_be_bytes(),
        }
    }

    pub fn u32_bytes(self, v: u32) -> [u8; 4] {
        match self {
            Self::LittleEndian => v.to_le_bytes(),
            Self::BigEndian => v.to_be_bytes(),
        }
    }
}

fn type_size(typ: u16) -> Option<usize> {
    Some(match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

fn largest_number_in(typ: u16) -> Option<usize> {
    match typ {
        field_type::RATIONAL | field_type::SIGNED_RATIONAL => type_size(field_type::LONG),
        _ => type_size(typ),
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub tag: u16,
    pub typ: u16,
    pub count: u32,
    pub value: Range<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct TiffReader<'a> {
    pub bytes: &'a [u8],
    pub order: ByteOrder,
}

impl<'a> TiffReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<(Self, usize)> {
        let order = ByteOrder::of_mark(bytes.get(..2)?)?;
        let tiff = Self { bytes, order };
        let known = [
            STANDARD_MAGIC,
            OLYMPUS_RO_MAGIC,
            OLYMPUS_SR_MAGIC,
            PANASONIC_RW2_MAGIC,
        ];
        if !known.contains(&tiff.u16(2)?) {
            return None;
        }
        Some((tiff, tiff.u32(4)? as usize))
    }

    pub fn u16(&self, at: usize) -> Option<u16> {
        let v = *self.bytes.get(at..)?.first_chunk()?;
        Some(match self.order {
            ByteOrder::LittleEndian => u16::from_le_bytes(v),
            ByteOrder::BigEndian => u16::from_be_bytes(v),
        })
    }

    pub fn u32(&self, at: usize) -> Option<u32> {
        let v = *self.bytes.get(at..)?.first_chunk()?;
        Some(match self.order {
            ByteOrder::LittleEndian => u32::from_le_bytes(v),
            ByteOrder::BigEndian => u32::from_be_bytes(v),
        })
    }

    fn entry_table(&self, ifd: usize) -> Option<Range<usize>> {
        let n = self.u16(ifd)? as usize;
        let entries_at = ifd + IFD_COUNT_BYTES;
        let table = entries_at..entries_at + n * IFD_ENTRY_BYTES;
        self.bytes.get(table.clone())?;
        Some(table)
    }

    pub fn ifd(&self, ifd: usize) -> Option<(Vec<Entry>, usize)> {
        let table = self.entry_table(ifd)?;
        let next = table.end;
        let entries = table
            .step_by(IFD_ENTRY_BYTES)
            .filter_map(|at| self.entry(at))
            .collect();
        Some((entries, next))
    }

    pub fn declared_tags(&self, ifd: usize) -> Option<Vec<u16>> {
        (self.entry_table(ifd)?.step_by(IFD_ENTRY_BYTES))
            .map(|at| self.u16(at))
            .collect()
    }

    fn entry(&self, at: usize) -> Option<Entry> {
        let (tag, typ, count) = (self.u16(at)?, self.u16(at + 2)?, self.u32(at + 4)?);
        let len = type_size(typ)?.checked_mul(count as usize)?;
        let start = match len <= INLINE_VALUE_MAX_BYTES {
            true => at + 8,
            false => self.u32(at + 8)? as usize,
        };
        let value = start..start.checked_add(len)?;
        self.bytes.get(value.clone())?;
        Some(Entry {
            tag,
            typ,
            count,
            value,
        })
    }

    pub fn pointer(&self, entries: &[Entry], tag: u16) -> Option<usize> {
        let e = entries.iter().find(|e| e.tag == tag && e.count == 1)?;
        match e.typ {
            field_type::LONG | field_type::IFD => self.u32(e.value.start).map(|v| v as usize),
            _ => None,
        }
    }

    pub fn whole_number(&self, entries: &[Entry], tag: u16) -> Option<u32> {
        let e = entries.iter().find(|e| e.tag == tag)?;
        match e.typ {
            field_type::SHORT => self.u16(e.value.start).map(u32::from),
            field_type::LONG => self.u32(e.value.start),
            _ => None,
        }
    }

    pub fn value_in_order(&self, entry: &Entry, order: ByteOrder) -> Vec<u8> {
        let value = &self.bytes[entry.value.clone()];
        match largest_number_in(entry.typ) {
            Some(number) if number > 1 && order != self.order => value
                .chunks(number)
                .flat_map(|n| n.iter().rev().copied())
                .collect(),
            _ => value.to_vec(),
        }
    }
}
