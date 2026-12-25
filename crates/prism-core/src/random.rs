pub const GOLDEN_RATIO_64: u64 = 0x9e37_79b9_7f4a_7c15;

pub(crate) fn splitmix64_finalize(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn seeded(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN_RATIO_64);
        splitmix64_finalize(self.state)
    }

    pub fn next_unit_f32(&mut self) -> f32 {
        const BITS_AN_F32_HOLDS_EXACTLY: u32 = 24;
        let bits = self.next_u64() >> (u64::BITS - BITS_AN_F32_HOLDS_EXACTLY);
        bits as f32 / (1u64 << BITS_AN_F32_HOLDS_EXACTLY) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sequence_is_the_one_splitmix64_publishes() {
        let mut random = SplitMix64::seeded(1_234_567);
        let drawn: [u64; 5] = std::array::from_fn(|_| random.next_u64());
        assert_eq!(
            drawn,
            [
                6_457_827_717_110_365_317,
                3_203_168_211_198_807_973,
                9_817_491_932_198_370_423,
                4_593_380_528_125_082_431,
                16_408_922_859_458_223_821,
            ]
        );
    }

    #[test]
    fn a_unit_draw_is_the_top_24_bits_of_the_next_number() {
        let (mut bits, mut units) = (SplitMix64::seeded(9), SplitMix64::seeded(9));
        for _ in 0..1000 {
            let unit = units.next_unit_f32();
            assert_eq!(unit, (bits.next_u64() >> 40) as f32 / 16_777_216.0);
            assert!((0.0..1.0).contains(&unit));
        }
    }
}
