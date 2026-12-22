use simd_adler32::Adler32;

const ZLIB_HEADER: [u8; 2] = [0x78, 0x01];
const ADLER_LEN: usize = size_of::<u32>();
const ADLER_MODULUS: u64 = 65521;
const ADLER_OF_NOTHING: u32 = 1;

#[rustfmt::skip]
const ZLIB_AND_BLOCK_HEADER: [u8; 54] = [
    120, 1, 237, 192, 3, 160, 36, 89, 150, 198, 241, 255, 119, 238, 141, 200, 204, 167,
    114, 75, 99, 174, 109, 219, 182, 109, 219, 182, 109, 219, 182, 109, 105, 140, 158, 150,
    74, 175, 158, 50, 51, 34, 238, 249, 118, 183, 106, 122, 166, 135, 59, 107, 213, 15,
];
const BITS_OF_THE_LAST_HEADER_BYTE: u32 = 5;

const SYMBOLS: usize = 286;
const END_OF_BLOCK: usize = 256;
const LONGEST_MATCH_SYMBOL: usize = 285;
const FIRST_LENGTH_SYMBOL: usize = 257;
const SHORTEST_MATCH: usize = 3;
const LONGEST_MATCH: usize = 258;
const LONGEST_RUN_WRITTEN_AS_LITERALS: u32 = 4;
const WORD_BITS: u32 = u64::BITS;
const WORD_BYTES: usize = size_of::<u64>();
const STORED_BLOCK_LEN: usize = u16::MAX as usize;
const STORED_BLOCK_HEADER_LEN: usize = 5;

#[rustfmt::skip]
const CODE_LENGTHS: [u8; SYMBOLS] = [
    2, 3, 4, 5, 5, 6, 6, 7, 7, 7, 8, 8, 8, 8, 8, 9, 9, 9, 9, 9, 9, 9, 10, 10, 10, 10, 10, 10, 10,
    10, 10, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 11, 11, 11, 11, 11, 11, 11,
    11, 11, 11, 10, 11, 10, 10, 10, 10, 10, 10, 10, 10, 10, 9, 9, 9, 9, 9, 8, 9, 8, 8, 8, 8, 8, 7,
    7, 7, 6, 6, 6, 5, 4, 3, 12, 12, 12, 9, 9, 11, 10, 11, 11, 10, 11, 11, 11, 11, 11, 11, 12, 11,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 9,
];

const CODES: [u16; SYMBOLS] = canonical_codes_first_bit_lowest(&CODE_LENGTHS);

const fn canonical_codes_first_bit_lowest(lengths: &[u8; SYMBOLS]) -> [u16; SYMBOLS] {
    const LONGEST_CODE: u8 = 16;
    let mut codes = [0u16; SYMBOLS];
    let mut next_code = 0u32;
    let mut len = 1;
    while len <= LONGEST_CODE {
        let mut symbol = 0;
        while symbol < SYMBOLS {
            if lengths[symbol] == len {
                codes[symbol] = (next_code as u16).reverse_bits() >> (LONGEST_CODE - len);
                next_code += 1;
            }
            symbol += 1;
        }
        next_code <<= 1;
        len += 1;
    }
    assert!(next_code == 2 << 16, "the code lengths fill the code space");
    codes
}

#[derive(Clone, Copy)]
struct LengthCode {
    symbol: u16,
    extra_bits: u8,
}

const MATCH_LENGTHS: usize = LONGEST_MATCH - SHORTEST_MATCH + 1;

const LENGTH_CODES: [LengthCode; MATCH_LENGTHS] = length_codes();

const fn length_codes() -> [LengthCode; MATCH_LENGTHS] {
    const SYMBOLS_WITHOUT_EXTRA_BITS: usize = 8;
    const SYMBOLS_PER_EXTRA_BIT: usize = 4;
    let longest = LengthCode {
        symbol: LONGEST_MATCH_SYMBOL as u16,
        extra_bits: 0,
    };
    let mut codes = [longest; MATCH_LENGTHS];
    let mut at = 0;
    let mut symbol = FIRST_LENGTH_SYMBOL;
    while symbol < LONGEST_MATCH_SYMBOL {
        let nth = symbol - FIRST_LENGTH_SYMBOL;
        let extra_bits = if nth < SYMBOLS_WITHOUT_EXTRA_BITS {
            0
        } else {
            nth / SYMBOLS_PER_EXTRA_BIT - 1
        };
        let end = at + (1 << extra_bits);
        while at < end && at < MATCH_LENGTHS - 1 {
            codes[at] = LengthCode {
                symbol: symbol as u16,
                extra_bits: extra_bits as u8,
            };
            at += 1;
        }
        symbol += 1;
    }
    codes
}

#[derive(Default)]
pub(super) struct BitRun {
    bytes: Vec<u8>,
    pending: u64,
    pending_len: u32,
}

impl BitRun {
    pub(super) fn zlib_block_after(out: Vec<u8>) -> Self {
        let mut stream = Self {
            bytes: out,
            ..Self::default()
        };
        let (&last, whole) = ZLIB_AND_BLOCK_HEADER
            .split_last()
            .expect("the header has bytes");
        stream.bytes.extend_from_slice(whole);
        stream.push(u64::from(last), BITS_OF_THE_LAST_HEADER_BYTE);
        stream
    }

    fn bit_len(&self) -> u64 {
        self.bytes.len() as u64 * 8 + u64::from(self.pending_len)
    }

    fn push(&mut self, bits: u64, len: u32) {
        self.pending |= bits << self.pending_len;
        let filled = self.pending_len + len;
        if filled < WORD_BITS {
            self.pending_len = filled;
            return;
        }
        self.bytes.extend_from_slice(&self.pending.to_le_bytes());
        self.pending_len = filled - WORD_BITS;
        self.pending = bits.checked_shr(len - self.pending_len).unwrap_or(0);
    }

    fn push_symbol(&mut self, symbol: usize) {
        self.push(u64::from(CODES[symbol]), u32::from(CODE_LENGTHS[symbol]));
    }

    fn push_literals<const N: usize>(&mut self, bytes: &[u8; N]) {
        let (mut bits, mut len) = (0, 0);
        for &byte in bytes {
            bits |= u64::from(CODES[usize::from(byte)]) << len;
            len += u32::from(CODE_LENGTHS[usize::from(byte)]);
        }
        self.push(bits, len);
    }

    fn push_zeros(&mut self, run: u32) {
        const DISTANCE_ONE_CODE_BITS: u32 = 1;
        self.push_symbol(0);
        let mut left = run - 1;
        while left >= LONGEST_MATCH as u32 {
            self.push(
                u64::from(CODES[LONGEST_MATCH_SYMBOL]),
                u32::from(CODE_LENGTHS[LONGEST_MATCH_SYMBOL]) + DISTANCE_ONE_CODE_BITS,
            );
            left -= LONGEST_MATCH as u32;
        }
        if left > LONGEST_RUN_WRITTEN_AS_LITERALS {
            let past_shortest = left as usize - SHORTEST_MATCH;
            let code = LENGTH_CODES[past_shortest];
            self.push_symbol(usize::from(code.symbol));
            let extra = past_shortest & ((1 << code.extra_bits) - 1);
            self.push(
                extra as u64,
                u32::from(code.extra_bits) + DISTANCE_ONE_CODE_BITS,
            );
        } else {
            for _ in 0..left {
                self.push_symbol(0);
            }
        }
    }

    fn push_row(&mut self, row: &[u8]) {
        let (words, tail) = row.as_chunks::<WORD_BYTES>();
        let mut zeros = 0;
        for word in words {
            let value = u64::from_le_bytes(*word);
            if value == 0 {
                zeros += WORD_BYTES as u32;
                continue;
            }
            if zeros > 0 {
                let leading = value.trailing_zeros() / 8;
                self.push_zeros(zeros + leading);
                zeros = 0;
                if leading > 0 {
                    zeros = value.leading_zeros() / 8;
                    for &byte in &word[leading as usize..WORD_BYTES - zeros as usize] {
                        self.push_symbol(usize::from(byte));
                    }
                    continue;
                }
            }
            let trailing = value.leading_zeros() / 8;
            if trailing > 0 {
                for &byte in &word[..WORD_BYTES - trailing as usize] {
                    self.push_symbol(usize::from(byte));
                }
                zeros = trailing;
                continue;
            }
            let (halves, _) = word.as_chunks::<4>();
            for half in halves {
                self.push_literals(half);
            }
        }
        if zeros > 0 {
            self.push_zeros(zeros);
        }
        for &byte in tail {
            self.push_symbol(usize::from(byte));
        }
    }

    fn append(&mut self, run: &BitRun) {
        let (words, rest) = run.bytes.as_chunks::<WORD_BYTES>();
        assert!(rest.is_empty(), "a run holds whole words");
        for word in words {
            self.push(u64::from_le_bytes(*word), WORD_BITS);
        }
        self.push(run.pending, run.pending_len);
    }

    fn end_of_block_and_adler(mut self, adler: u32) -> Vec<u8> {
        self.push_symbol(END_OF_BLOCK);
        let pending_bytes = self.pending_len.div_ceil(8) as usize;
        self.bytes
            .extend_from_slice(&self.pending.to_le_bytes()[..pending_bytes]);
        self.bytes.extend_from_slice(&adler.to_be_bytes());
        self.bytes
    }
}

pub(super) struct Band {
    run: BitRun,
    adler: Adler32,
    raw_len: u64,
}

impl Band {
    pub(super) fn new() -> Self {
        Self {
            run: BitRun::default(),
            adler: Adler32::new(),
            raw_len: 0,
        }
    }

    pub(super) fn push_row(&mut self, filtered_row: &[u8]) {
        self.adler.write(filtered_row);
        self.raw_len += filtered_row.len() as u64;
        self.run.push_row(filtered_row);
    }
}

pub(super) fn compressed_len(bands: &[Band]) -> usize {
    let header_bits = (ZLIB_AND_BLOCK_HEADER.len() as u64 - 1) * 8;
    let bits = header_bits
        + u64::from(BITS_OF_THE_LAST_HEADER_BYTE)
        + bands.iter().map(|band| band.run.bit_len()).sum::<u64>()
        + u64::from(CODE_LENGTHS[END_OF_BLOCK]);
    bits.div_ceil(8) as usize + ADLER_LEN
}

pub(super) fn append_compressed(out: Vec<u8>, bands: Vec<Band>) -> Vec<u8> {
    let mut stream = BitRun::zlib_block_after(out);
    let mut adler = ADLER_OF_NOTHING;
    for band in bands {
        stream.append(&band.run);
        adler = adler_of_concatenation(adler, band.adler.finish(), band.raw_len);
    }
    stream.end_of_block_and_adler(adler)
}

fn adler_of_concatenation(first: u32, second: u32, second_len: u64) -> u32 {
    let low = |adler: u32| u64::from(adler & 0xFFFF);
    let high = |adler: u32| u64::from(adler >> 16);
    let len = second_len % ADLER_MODULUS;
    let sum = (low(first) + low(second) + ADLER_MODULUS - 1) % ADLER_MODULUS;
    let sum_of_sums =
        (high(first) + high(second) + len * low(first) + ADLER_MODULUS - len) % ADLER_MODULUS;
    ((sum_of_sums << 16) | sum) as u32
}

pub(super) fn longest_compressed_len_worth_keeping(raw_len: usize) -> usize {
    let full_blocks = raw_len.saturating_sub(1) / STORED_BLOCK_LEN;
    full_blocks * (STORED_BLOCK_LEN + STORED_BLOCK_HEADER_LEN)
        + (raw_len % STORED_BLOCK_LEN + STORED_BLOCK_HEADER_LEN)
        + ZLIB_HEADER.len()
        + ADLER_LEN
}

pub(super) fn stored_len(raw_len: usize) -> usize {
    ZLIB_HEADER.len()
        + raw_len.div_ceil(STORED_BLOCK_LEN) * STORED_BLOCK_HEADER_LEN
        + raw_len
        + ADLER_LEN
}

pub(super) struct StoredStream<'a> {
    out: &'a mut Vec<u8>,
    raw_left: usize,
    room_in_block: usize,
    adler: Adler32,
}

impl<'a> StoredStream<'a> {
    pub(super) fn new(out: &'a mut Vec<u8>, raw_len: usize) -> Self {
        out.extend_from_slice(&ZLIB_HEADER);
        Self {
            out,
            raw_left: raw_len,
            room_in_block: 0,
            adler: Adler32::new(),
        }
    }

    pub(super) fn write(&mut self, mut data: &[u8]) {
        self.adler.write(data);
        while !data.is_empty() {
            if self.room_in_block == 0 {
                self.open_block();
            }
            let (now, later) = data.split_at(data.len().min(self.room_in_block));
            self.out.extend_from_slice(now);
            self.room_in_block -= now.len();
            self.raw_left -= now.len();
            data = later;
        }
    }

    fn open_block(&mut self) {
        let len = self.raw_left.min(STORED_BLOCK_LEN);
        let is_last = len == self.raw_left;
        self.out.push(u8::from(is_last));
        self.out.extend_from_slice(&(len as u16).to_le_bytes());
        self.out.extend_from_slice(&(!(len as u16)).to_le_bytes());
        self.room_in_block = len;
    }

    pub(super) fn finish(self) {
        assert_eq!(self.raw_left, 0, "every announced byte was stored");
        self.out
            .extend_from_slice(&self.adler.finish().to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_of_two_parts_combine_into_the_checksum_of_the_whole() {
        let whole: Vec<u8> = (0..200_000u32).map(|i| (i * 31 % 255) as u8).collect();
        let checksum = |bytes: &[u8]| {
            let mut adler = Adler32::new();
            adler.write(bytes);
            adler.finish()
        };
        for split in [0, 1, 5552, 65521, 65522, 131_042, 199_999, 200_000] {
            let (first, second) = whole.split_at(split);
            assert_eq!(
                adler_of_concatenation(checksum(first), checksum(second), second.len() as u64),
                checksum(&whole),
                "split at {split}"
            );
        }
    }
}
