use super::masks::LivePart;
use super::*;
use crate::internal::{
    PlateChooseParams, PlateFuseParams, PlateGatherHParams, PlateGatherVParams, PlateSide,
};
use crate::util::ContentHash;
use crate::wgsl::block::WgslEnum;

pub(super) struct MatteSplit {
    pub(super) matte: Img,
    pub(super) selects_fore: Img,
    pub(super) selects_back: Img,
}

const GATHER_SHARES_OF_THE_LONG_EDGE: [f32; 2] = [0.04, 0.008];
const MOST_TAPS_PER_SIDE: i32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gather {
    radius_px: i32,
}

impl Gather {
    fn step_px(self) -> i32 {
        (self.radius_px + MOST_TAPS_PER_SIDE - 1) / MOST_TAPS_PER_SIDE
    }

    fn taps_per_side(self) -> i32 {
        self.radius_px / self.step_px()
    }

    fn reach_px(self) -> u32 {
        (self.taps_per_side() * self.step_px()) as u32
    }
}

fn gathers(render_px_per_long_edge: f32) -> [Gather; 2] {
    GATHER_SHARES_OF_THE_LONG_EDGE.map(|share| Gather {
        radius_px: (share * render_px_per_long_edge).round().max(1.0) as i32,
    })
}

pub(super) fn plate_reach(render_px_per_long_edge: f32) -> ReachPx {
    let px = gathers(render_px_per_long_edge)
        .iter()
        .map(|g| g.reach_px())
        .sum();
    ReachPx { x: px, y: px }
}

impl<'a> Exec<'a> {
    pub(super) fn render_px_per_long_edge(&self) -> f32 {
        self.pass.scale.render_px_per_pt(self.pass.long_edge)
    }

    pub(super) fn matte_layer(&self, mask: &Mask) -> Result<Option<usize>> {
        for (i, layer) in mask.layers.iter().enumerate() {
            if !self.res.noop(&layer.source) && self.res.tool(&layer.source)?.matte {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    pub(super) fn decontaminates(&self, ms: &MaskStack) -> Result<bool> {
        let renders_only_the_mask = self.pass.stop.and_then(Stop::mask) == Some(ms.id);
        Ok(!renders_only_the_mask && self.matte_layer(&ms.mask)?.is_some())
    }

    pub(super) fn plate_key(&self, mask: &Mask) -> u64 {
        ("the plate under", self.res.layers_key(mask), mask.invert).content_hash()
    }

    pub(super) fn plate(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        split: &MatteSplit,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        let site = self.site_of(input, self.pass.scale);
        let [fore, back] = self.plate_estimates(ms, input, split, input_key)?;
        let plate = self.texture(input.img.size, crate::wgsl::WORKING, "plate");
        self.internal(
            PlateChooseParams {
                invert: ms.mask.invert as u32,
            },
            input,
            site,
            &[
                Res::Tex(&split.matte),
                Res::Tex(&fore),
                Res::Tex(&back),
                Res::Tex(&split.selects_fore),
                Res::Tex(&split.selects_back),
                Res::Tex(&plate),
            ],
            plate.size,
        )?;
        Ok(plate)
    }

    fn plate_estimates(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        split: &MatteSplit,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<[Img; 2]> {
        let matte_at = (self.matte_layer(&ms.mask)?).expect("a plate goes under a matte");
        let matte_key = self.res.instance_key(&ms.mask.layers[matte_at].source);
        let keys = input_key.map(|k| {
            [PlateSide::Fore, PlateSide::Back]
                .map(|side| k.then(("plate estimate", matte_key, side.code())))
        });
        if let Some([fore, back]) = &keys
            && let (Some(fore), Some(back)) = (self.kept_image(fore), self.kept_image(back))
        {
            return Ok([fore, back]);
        }
        let estimates = self.new_plate_estimates(input, split)?;
        let the_next_frame_reads_them = match (self.live_part_of(ms), input_key) {
            (Some(LivePart::MaskLayer(at)), Some(input_key)) if at == matte_at => {
                let matte = ms.mask.layers[matte_at].source.id();
                (self.eng.caches).the_drag_kept_the_matte(matte, input_key.digest(), matte_key)
            }
            (Some(LivePart::MaskLayer(_)), _) => true,
            _ => false,
        };
        if let Some(keys) = keys
            && the_next_frame_reads_them
        {
            for (key, estimate) in keys.into_iter().zip(&estimates) {
                self.keep_image(key, estimate, input);
            }
        }
        Ok(estimates)
    }

    fn new_plate_estimates(&mut self, input: &FramePixels, split: &MatteSplit) -> Result<[Img; 2]> {
        let site = self.site_of(input, self.pass.scale);
        let (mut fore, mut back) = (input.img.clone(), input.img.clone());
        for gather in gathers(self.render_px_per_long_edge()) {
            let fore_nearby = self.gathered(input, site, split, &fore, PlateSide::Fore, gather)?;
            let back_nearby = self.gathered(input, site, split, &back, PlateSide::Back, gather)?;
            let nearby = [&fore_nearby, &back_nearby];
            fore = self.fused(input, site, split, nearby, PlateSide::Fore)?;
            back = self.fused(input, site, split, nearby, PlateSide::Back)?;
        }
        Ok([fore, back])
    }

    fn gathered(
        &mut self,
        input: &FramePixels,
        site: Site,
        split: &MatteSplit,
        estimate: &Img,
        side: PlateSide,
        gather: Gather,
    ) -> Result<Img> {
        let size = input.img.size;
        let across = self.texture(size, crate::wgsl::WORKING, "plate across");
        self.internal(
            PlateGatherHParams {
                side: side.code(),
                taps_per_side: gather.taps_per_side(),
                step_px: gather.step_px(),
            },
            input,
            site,
            &[
                Res::Tex(&split.matte),
                Res::Tex(estimate),
                Res::Tex(&across),
            ],
            size,
        )?;
        let gathered = self.texture(size, crate::wgsl::WORKING, "plate gathered");
        self.internal(
            PlateGatherVParams {
                taps_per_side: gather.taps_per_side(),
                step_px: gather.step_px(),
            },
            input,
            site,
            &[Res::Tex(&across), Res::Tex(&gathered)],
            size,
        )?;
        Ok(gathered)
    }

    fn fused(
        &mut self,
        input: &FramePixels,
        site: Site,
        split: &MatteSplit,
        [fore_nearby, back_nearby]: [&Img; 2],
        side: PlateSide,
    ) -> Result<Img> {
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "plate estimate");
        self.internal(
            PlateFuseParams { side: side.code() },
            input,
            site,
            &[
                Res::Tex(&split.matte),
                Res::Tex(fore_nearby),
                Res::Tex(back_nearby),
                Res::Tex(&out),
            ],
            out.size,
        )?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gather_takes_at_most_its_tap_budget_and_never_reaches_past_its_radius() {
        for radius_px in 1..2000 {
            let g = Gather { radius_px };
            assert!(g.taps_per_side() <= MOST_TAPS_PER_SIDE, "{g:?}");
            assert!(g.reach_px() <= radius_px as u32, "{g:?}");
            assert!(g.taps_per_side() >= 1, "{g:?}");
        }
    }

    #[test]
    fn the_plate_reaches_as_far_as_its_two_gathers_together() {
        assert_eq!(
            plate_reach(640.0),
            ReachPx {
                x: 26 + 5,
                y: 26 + 5
            }
        );
        assert_eq!(plate_reach(1.0), ReachPx { x: 2, y: 2 });
    }
}
