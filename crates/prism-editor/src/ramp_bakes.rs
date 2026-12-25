use rune::Pixels;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::widgets::HslTrackKind;

pub(crate) const RAMPS_KEPT_AT_MOST: usize = 48;
pub(crate) const SIZE_BUCKET_PX: u32 = 32;
const SIZE_BUCKET_GROWTH: f32 = 1.25;

fn top_of_its_bucket(px: u32) -> u32 {
    let mut top = SIZE_BUCKET_PX;
    while top < px {
        let grown = (top as f32 * SIZE_BUCKET_GROWTH) as u32;
        top = grown.div_ceil(SIZE_BUCKET_PX).max(top / SIZE_BUCKET_PX + 1) * SIZE_BUCKET_PX;
    }
    top
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ramp {
    WheelHueTrack,
    LightTrack,
    Wheel,
    HueStrip,
    HueAndSaturation {
        lightness_percent: i32,
        chroma_percent: i32,
        hue: i32,
    },
    LuminanceStrip {
        hue: i32,
    },
    HslTrack {
        kind: HslTrackKind,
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
        for first in [609, 700, 768] {
            let bakes = RampBakes::default();
            let mut baked = Vec::new();
            for w in [first, 650, 768, 609] {
                bakes.get(Ramp::HueStrip, [w, 12], |w, h| {
                    baked.push([w, h]);
                    blank(w, h)
                });
            }
            assert_eq!(
                baked,
                [[768, 12]],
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
        assert_eq!(baked, [[384, 8], [384, 30]]);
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
    fn buckets_grow_by_a_quarter_so_a_widening_panel_bakes_a_few_times_not_every_step() {
        let tops: Vec<u32> = (1..=2048).map(top_of_its_bucket).collect();
        let mut distinct = tops.clone();
        distinct.dedup();
        assert_eq!(&distinct[..5], [32, 64, 96, 128, 160]);
        assert!(
            distinct.len() < 2048 / SIZE_BUCKET_PX as usize / 3,
            "{} bakes",
            distinct.len()
        );
        for (px, top) in (1..=2048).zip(tops) {
            assert!(top >= px, "never drawn larger than baked");
            assert!(
                top as f32 <= (px as f32 * SIZE_BUCKET_GROWTH).max(SIZE_BUCKET_PX as f32) + 32.0,
                "{px} px drawn from a {top} px bake"
            );
            assert_eq!(top % SIZE_BUCKET_PX, 0);
        }
    }

    #[test]
    fn the_least_recently_used_bake_goes_once_more_than_the_cap_are_kept() {
        let bakes = RampBakes::default();
        let track = |i: usize| Ramp::HslTrack {
            kind: HslTrackKind::Hue,
            prev_hue: 0,
            cur_hue: i as i32,
            next_hue: 0,
        };
        let size = [SIZE_BUCKET_PX, 12];
        for i in 0..RAMPS_KEPT_AT_MOST {
            bakes.get(track(i), size, blank);
        }
        bakes.get(track(0), size, blank);
        bakes.get(track(RAMPS_KEPT_AT_MOST), size, blank);
        assert_eq!(bakes.len(), RAMPS_KEPT_AT_MOST);
        let mut rebaked = false;
        bakes.get(track(0), size, |w, h| {
            rebaked = true;
            blank(w, h)
        });
        assert!(!rebaked, "the one used again is kept");
        bakes.get(track(1), size, |w, h| {
            rebaked = true;
            blank(w, h)
        });
        assert!(rebaked, "the least recently used one was evicted");
    }
}
