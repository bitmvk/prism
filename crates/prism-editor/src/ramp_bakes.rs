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
    HslTrack { kind: u8, prev_hue: i32, cur_hue: i32, next_hue: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Bucket {
    ramp: Ramp,
    w: u32,
    h: u32,
}

impl Bucket {
    fn of(ramp: Ramp, [w, h]: [u32; 2]) -> Self {
        Self { ramp, w: w / SIZE_BUCKET_PX, h: h / SIZE_BUCKET_PX }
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
    pub(crate) fn get(&self, ramp: Ramp, size_px: [u32; 2], bake: impl FnOnce(u32, u32) -> Pixels) -> Pixels {
        let used = self.uses.get() + 1;
        self.uses.set(used);
        let mut baked = self.baked.borrow_mut();
        let entry = baked.entry(Bucket::of(ramp, size_px)).or_insert_with(|| {
            crate::test_seam::note(crate::test_seam::Seen::RampBaked);
            Baked { pixels: bake(size_px[0], size_px[1]), last_used: used }
        });
        entry.last_used = used;
        let pixels = entry.pixels.clone();
        if baked.len() > RAMPS_KEPT_AT_MOST
            && let Some(oldest) = baked.iter().min_by_key(|(_, b)| b.last_used).map(|(k, _)| *k)
        {
            baked.remove(&oldest);
        }
        pixels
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
    fn a_resize_step_within_a_bucket_reuses_the_bake_drawn_at_the_first_size() {
        let bakes = RampBakes::default();
        let mut baked = Vec::new();
        for w in [640, 641, 650, 659] {
            bakes.get(Ramp::HueStrip, [w, 12], |w, h| {
                baked.push(w);
                blank(w, h)
            });
        }
        assert_eq!(baked, [640], "one bake, at the size first asked for");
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
