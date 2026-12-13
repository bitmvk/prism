use rune::Pixels;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub(crate) const RAMPS_KEPT_AT_MOST: usize = 48;
pub(crate) const SIZE_BUCKET_PX: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ramp {
    WheelHueTrack,
    Wheel,
    HueStrip,
    HslTrack {
        kind: u8,
        prev_hue: i32,
        cur_hue: i32,
        next_hue: i32,
    },
}

impl Ramp {
    fn is_a_disc(self) -> bool {
        self == Ramp::Wheel
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Bucket {
    ramp: Ramp,
    baked_px: [u32; 2],
}

impl Bucket {
    fn of(ramp: Ramp, [w, h]: [u32; 2]) -> Self {
        let top_of_its_bucket = |px: u32| px.div_ceil(SIZE_BUCKET_PX).max(1) * SIZE_BUCKET_PX;
        let baked_px = match ramp.is_a_disc() {
            true => [top_of_its_bucket(w.max(h)); 2],
            false => [top_of_its_bucket(w), h],
        };
        Self { ramp, baked_px }
    }
}

struct Baked {
    pixels: Pixels,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct RampBakes {
    baked: RefCell<HashMap<Bucket, Baked>>,
    uses: Cell<u64>,
}

impl RampBakes {
    pub(crate) fn get(
        &self,
        ramp: Ramp,
        size_px: [u32; 2],
        bake: impl FnOnce(u32, u32) -> Pixels,
    ) -> Pixels {
        let used = self.uses.get() + 1;
        self.uses.set(used);
        let mut baked = self.baked.borrow_mut();
        let bucket = Bucket::of(ramp, size_px);
        let entry = baked.entry(bucket).or_insert_with(|| {
            crate::test_seam::note(crate::test_seam::Seen::RampBaked);
            let [w, h] = bucket.baked_px;
            Baked {
                pixels: bake(w, h),
                last_used: used,
            }
        });
        entry.last_used = used;
        let pixels = entry.pixels.clone();
        if baked.len() > RAMPS_KEPT_AT_MOST
            && let Some(oldest) = baked
                .iter()
                .min_by_key(|(_, b)| b.last_used)
                .map(|(k, _)| *k)
        {
            baked.remove(&oldest);
        }
        pixels
    }

    pub(crate) fn forget_the_bakes(&self) {
        self.baked.borrow_mut().clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.baked.borrow().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(w: u32, h: u32) -> Pixels {
        let px = Pixels::new();
        px.set(w, h, vec![0; (w * h * 4) as usize]);
        px
    }

    #[test]
    fn a_bucket_is_baked_once_at_its_top_edge_whatever_size_asked_first() {
        for first in [641, 659, 672] {
            let bakes = RampBakes::default();
            let mut baked = Vec::new();
            for w in [first, 650, 672, 641] {
                bakes.get(Ramp::HueStrip, [w, 12], |w, h| {
                    baked.push([w, h]);
                    blank(w, h)
                });
            }
            assert_eq!(
                baked,
                [[672, 12]],
                "one bake at the bucket's top, never drawn larger than baked"
            );
        }
    }

    #[test]
    fn two_track_heights_never_share_a_bake() {
        let bakes = RampBakes::default();
        let mut baked = Vec::new();
        for h in [8, 30] {
            bakes.get(Ramp::WheelHueTrack, [300, h], |w, h| {
                baked.push([w, h]);
                blank(w, h)
            });
        }
        assert_eq!(baked, [[320, 8], [320, 30]]);
    }

    #[test]
    fn a_disc_is_baked_square_at_the_top_of_its_size_bucket() {
        let bakes = RampBakes::default();
        let mut baked = Vec::new();
        for side in [260, 280, 288] {
            bakes.get(Ramp::Wheel, [side, side], |w, h| {
                baked.push([w, h]);
                blank(w, h)
            });
        }
        assert_eq!(baked, [[288, 288]]);
    }

    #[test]
    fn the_least_recently_used_bake_goes_once_more_than_the_cap_are_kept() {
        let bakes = RampBakes::default();
        let size = |i: usize| [SIZE_BUCKET_PX * (i as u32 + 1), 12];
        for i in 0..RAMPS_KEPT_AT_MOST {
            bakes.get(Ramp::HueStrip, size(i), blank);
        }
        bakes.get(Ramp::HueStrip, size(0), blank);
        bakes.get(Ramp::HueStrip, size(RAMPS_KEPT_AT_MOST), blank);
        assert_eq!(bakes.len(), RAMPS_KEPT_AT_MOST);
        let mut rebaked = false;
        bakes.get(Ramp::HueStrip, size(0), |w, h| {
            rebaked = true;
            blank(w, h)
        });
        assert!(!rebaked, "the one used again is kept");
        bakes.get(Ramp::HueStrip, size(1), |w, h| {
            rebaked = true;
            blank(w, h)
        });
        assert!(rebaked, "the least recently used one was evicted");
    }
}
