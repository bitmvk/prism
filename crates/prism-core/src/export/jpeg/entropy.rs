use super::{BLOCK_LEN, Block, HUFFMAN_CODE_LENGTHS, MARKER_PREFIX, ZIGZAG_TO_NATURAL};

const WORD_BITS: u32 = u32::BITS;
const SYMBOLS: usize = 256;
const LONGEST_ZERO_RUN: u32 = 15;
const SIXTEEN_ZEROS_SYMBOL: u8 = 0xF0;
const END_OF_BLOCK_SYMBOL: u8 = 0x00;
const STUFFING_AFTER_A_MARKER_PREFIX: u8 = 0x00;
const PADDING_BITS: u32 = 7;
const PADDING: u32 = (1 << PADDING_BITS) - 1;

#[derive(Clone, Copy, Default)]
struct Code {
    bits: u16,
    len: u8,
}

pub(super) struct HuffmanTable([Code; SYMBOLS]);

impl HuffmanTable {
    pub(super) fn empty() -> Self {
        Self([Code::default(); SYMBOLS])
    }

    pub(super) fn canonical(codes_of_each_length: &[u8], symbols: &[u8]) -> Self {
        assert_eq!(codes_of_each_length.len(), HUFFMAN_CODE_LENGTHS);
        let mut table = Self::empty();
        let mut symbols = symbols.iter();
        let mut next_code = 0u32;
        for (len, &count) in (1u8..).zip(codes_of_each_length) {
            for &symbol in symbols.by_ref().take(usize::from(count)) {
                table.0[usize::from(symbol)] = Code {
                    bits: next_code as u16,
                    len,
                };
                next_code += 1;
            }
            next_code <<= 1;
        }
        table
    }

    fn code_of(&self, symbol: u8) -> Code {
        let code = self.0[usize::from(symbol)];
        assert!(code.len > 0, "the table codes every symbol of a block");
        code
    }
}

#[derive(Default, Clone)]
struct BitQueue {
    bits: u64,
    len: u32,
}

impl BitQueue {
    fn push(&mut self, bits: u32, len: u32) {
        self.bits = (self.bits << len) | u64::from(bits);
        self.len += len;
    }

    fn pop(&mut self, len: u32) -> u64 {
        self.len -= len;
        self.bits >> self.len
    }

    fn unpopped(&self) -> u32 {
        (self.bits & ((1 << self.len) - 1)) as u32
    }
}

#[derive(Default, Clone)]
pub(super) struct BitRun {
    words: Vec<u32>,
    partial_word: BitQueue,
}

impl BitRun {
    pub(super) fn byte_len(&self) -> usize {
        (self.words.len() + 1) * size_of::<u32>()
    }

    pub(super) fn push_block(
        &mut self,
        block: &Block,
        dc_prediction: i32,
        dc: &HuffmanTable,
        ac: &HuffmanTable,
    ) {
        self.push_coefficient(dc, 0, block[0] - dc_prediction);
        let mut zero_run = 0;
        for &natural in &ZIGZAG_TO_NATURAL[1..] {
            let value = block[natural];
            if value == 0 {
                zero_run += 1;
                continue;
            }
            while zero_run > LONGEST_ZERO_RUN {
                self.push_code(ac.code_of(SIXTEEN_ZEROS_SYMBOL));
                zero_run -= LONGEST_ZERO_RUN + 1;
            }
            self.push_coefficient(ac, zero_run as u8, value);
            zero_run = 0;
        }
        if block[ZIGZAG_TO_NATURAL[BLOCK_LEN - 1]] == 0 {
            self.push_code(ac.code_of(END_OF_BLOCK_SYMBOL));
        }
    }

    fn push(&mut self, bits: u32, len: u32) {
        self.partial_word.push(bits, len);
        if self.partial_word.len >= WORD_BITS {
            let word = self.partial_word.pop(WORD_BITS) as u32;
            self.words.push(word);
        }
    }

    fn push_code(&mut self, code: Code) {
        self.push(u32::from(code.bits), u32::from(code.len));
    }

    fn push_coefficient(&mut self, table: &HuffmanTable, zero_run: u8, value: i32) {
        let size = u32::BITS - value.unsigned_abs().leading_zeros();
        let ones_complement_if_negative = value - i32::from(value < 0);
        let magnitude_bits = ones_complement_if_negative as u32 & ((1 << size) - 1);
        let code = table.code_of((zero_run << 4) | size as u8);
        self.push(
            (u32::from(code.bits) << size) | magnitude_bits,
            u32::from(code.len) + size,
        );
    }
}

pub(super) struct ScanStream {
    out: Vec<u8>,
    queue: BitQueue,
}

impl ScanStream {
    pub(super) fn after(mut header: Vec<u8>, expected_scan_len: usize) -> Self {
        header.reserve(expected_scan_len);
        Self {
            out: header,
            queue: BitQueue::default(),
        }
    }

    pub(super) fn append(&mut self, run: &BitRun) {
        for &word in &run.words {
            self.push(word, WORD_BITS);
        }
        self.push(run.partial_word.unpopped(), run.partial_word.len);
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        self.push(PADDING, PADDING_BITS);
        self.out
    }

    fn push(&mut self, bits: u32, len: u32) {
        self.queue.push(bits, len);
        while self.queue.len >= u8::BITS {
            let byte = self.queue.pop(u8::BITS) as u8;
            self.out.push(byte);
            if byte == MARKER_PREFIX {
                self.out.push(STUFFING_AFTER_A_MARKER_PREFIX);
            }
        }
    }
}
