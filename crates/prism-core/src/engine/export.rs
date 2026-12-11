use super::*;

impl Engine {
    pub(crate) fn export_source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        let src = self.source(rec)?;
        match &src.original {
            Some(Original::BinnedRaw(o)) => {
                let full = crate::raw::decode_full(src.id.clone(), src.content_hash, &o.bytes)?;
                Ok(Arc::new(full))
            }
            _ => Ok(src),
        }
    }

    pub fn export_image(
        &self,
        rec: &EditRecord,
        encoder: ExportEncoder,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let depth = encoder.depth();
        let result = self
            .export_source(rec)
            .and_then(|src| self.export_image_from(rec, src, depth, size, sharpening));
        self.caches.forget_uploads();
        result
    }

    fn export_image_from(
        &self,
        rec: &EditRecord,
        src: Arc<SourceImage>,
        depth: ExportDepth,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let ctx = RenderCtx::final_render(self);
        let scale = self.without_tools_whose_hooks_fail(rec, |res| {
            let size_at = |scale: RenderScale| -> Result<Size> {
                let view = ReadView::whole(scale.reading_opened());
                let layout = ctx.layout(res, &src, view.scale)?;
                let long = src.size.long_edge() as f32;
                Ok(Self::out_region(layout.final_frame, long, view).size())
            };
            Ok(match size {
                ExportSize::LongEdge(target) if target > 0 => {
                    let full = size_at(RenderScale::SOURCE)?.long_edge();
                    let mut s = 1.0;
                    if target < full {
                        s = target as f32 / full as f32;
                        const MAX_SCALE_CORRECTIONS: usize = 4;
                        for _ in 0..MAX_SCALE_CORRECTIONS {
                            let got = size_at(RenderScale::new(s))?.long_edge();
                            if got == target {
                                break;
                            }
                            s *= (target as f32 + 0.25) / got as f32;
                        }
                    }
                    RenderScale::new(s)
                }
                _ => RenderScale::SOURCE,
            })
        })?;
        let export = Render::export(RenderRequest::full(scale));
        let (size, pixels) = match depth {
            ExportDepth::Eight => {
                let ((size, data), _) = self.render_from(rec, &export, src, Rgb8)?;
                (size, ExportPixels::Rgb8(data))
            }
            ExportDepth::Sixteen => {
                let ((size, data), _) = self.render_from(rec, &export, src, Rgb16)?;
                (size, ExportPixels::Rgb16(data))
            }
        };
        let mut img = ExportImage {
            size,
            pixels,
            space: rec.output.space.clone(),
        };
        if let Some(s) = sharpening {
            img.sharpen(s);
        }
        Ok(img)
    }
}
