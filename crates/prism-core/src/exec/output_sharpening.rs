use super::*;

const NEIGHBOURS_REACH_PX: i32 = 1;

fn blur_reach_px(sharpening: Sharpening) -> i32 {
    (sharpening.sigma_px() * 3.0).ceil() as i32
}

impl Exec<'_> {
    pub(super) fn output_sharpening_reach(&self) -> i32 {
        (self.pass.switches.output_sharpening).map_or(0, |sharpening| {
            blur_reach_px(sharpening) + NEIGHBOURS_REACH_PX
        })
    }

    pub(super) fn sharpened_for_output(&mut self, rendered: FramePixels) -> Result<FramePixels> {
        let Some(sharpening) = self.pass.switches.output_sharpening else {
            return Ok(rendered);
        };
        let sigma_px = sharpening.sigma_px();
        let size = rendered.img.size;
        let site = self.site_of(&rendered, self.pass.scale);
        let across = self.texture(size, wgpu::TextureFormat::R32Float, "output sharpen across");
        self.internal(
            OutputSharpenBaseHParams { sigma_px },
            &rendered,
            site,
            &[Res::Tex(&across)],
            size,
        )?;
        let levels = self.texture(size, TWO_CHANNEL_FORMAT, "output sharpen levels");
        self.internal(
            OutputSharpenBaseVParams { sigma_px },
            &rendered,
            site,
            &[Res::Tex(&across), Res::Tex(&levels)],
            size,
        )?;
        let sharpened = self.texture(size, crate::wgsl::WORKING, "output sharpened");
        self.internal(
            OutputSharpenFinishParams {
                sigma_px,
                strength: sharpening.strength(),
            },
            &rendered,
            site,
            &[Res::Tex(&levels), Res::Tex(&sharpened)],
            size,
        )?;
        Ok(FramePixels {
            img: sharpened,
            ..rendered
        })
    }
}
