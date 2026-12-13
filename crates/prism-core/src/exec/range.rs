use super::*;

#[derive(Clone)]
pub(crate) struct RangeInput {
    pub img: Img,
    pub frame: FrameExtent,
    pub scale: ReadScale,
    pub key: Key<RangeInputKey>,
}

const ANALYSIS_BASE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

impl<'a> Exec<'a> {
    pub(super) fn range_guided(&self) -> bool {
        let canon = self.canonical();
        self.render_per_canonical(&canon) > self.analysis_scale_for(&canon)
    }

    pub(super) fn range_ratio(&self) -> f32 {
        let canon = self.canonical();
        self.analysis_scale_for(&canon)
            .per_nonzero(self.render_per_canonical(&canon))
    }

    pub(super) fn range_radius(&self, ratio: f32) -> i32 {
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let source = (RANGE_GUIDE_RADIUS * render.get()).round().max(1.0) as i32;
        let analysis = (2.0 / ratio.max(1e-6)).ceil() as i32;
        source.max(analysis.max(1))
    }

    pub(super) fn analysis_base(
        &mut self,
        src: &Arc<SourceImage>,
        scale: ReadScale,
        reader: AnalysisReader,
    ) -> Result<Img> {
        self.submit();
        let developed = Stop::BeforeStack {
            raw_tools: self.res.raw_tool_count(),
        };
        let pass = self.sub_pass(src.clone(), scale, developed, None)?;
        self.in_sub_pass(pass, |ex| ex.get_or_build_analysis_base(reader))
    }

    fn range_input_parts(&self, ms: &MaskStack) -> (Key<RangeInputKey>, FrameExtent, ReadScale) {
        let canon = self.canonical();
        let scale = self.analysis_scale_for(&canon);
        let frame = self.pass.plan.layout.frame_of(ms.id);
        let key = Engine::probe_input_key_for_entries(
            &canon,
            self.res,
            self.res.raw_key(),
            self.res.key_rendered_before(ms.id),
            self.pass.plan.layout.host_data.generation(),
        )
        .derive((scale.bits(), canon.size));
        (key, frame, scale)
    }

    fn range_input(
        &mut self,
        ms: &MaskStack,
        key: Key<RangeInputKey>,
        frame: FrameExtent,
        scale: ReadScale,
    ) -> Result<RangeInput> {
        if let Some(i) = self.range_inputs.get(&ms.id) {
            return Ok(i.clone());
        }
        let canon = self.canonical();
        let cached = self.eng.caches.get(&key, &self.ctx.hold);
        let input = if let Some(i) = cached {
            (*i).clone()
        } else {
            self.eng.range_inputs.fetch_add(1, Ordering::Relaxed);
            let base = self.analysis_base(&canon, scale, AnalysisReader::RangeMasks)?;
            let size = padded(frame.px(canon.size.long_edge() as f32, scale)).size();
            let dst =
                self.texture_a_cache_keeps(size, wgpu::TextureFormat::Rgba16Float, "range input");
            self.submit();
            let pass = self.sub_pass(
                canon.clone(),
                scale,
                Stop::Before(ms.id),
                Some((base, scale)),
            )?;
            self.in_sub_pass(pass, |ex| {
                let out = ex.whole_out();
                ex.each_tile(out, |ex, frame_px, rect| {
                    ex.stamp_into(frame_px, &dst, rect)
                })
            })?;
            let input = RangeInput {
                img: dst,
                frame,
                scale,
                key: key.clone(),
            };
            if self.pass.switches.caching {
                let bytes = img_bytes(&input.img);
                self.eng
                    .caches
                    .put(key, input.clone(), bytes, &self.ctx.hold);
            }
            input
        };
        self.range_inputs.insert(ms.id, input.clone());
        Ok(input)
    }

    fn range_layer_mask(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        input: &RangeInput,
    ) -> Result<Img> {
        let key: Key<RangeMaskKey> = input.key.derive(self.res.instance_key(inst));
        self.submit();
        let pass = self.sub_pass(self.canonical(), input.scale, Stop::Before(ms.id), None)?;
        let frame_px = FramePixels {
            img: input.img.clone(),
            frame: input.frame,
            origin: [0, 0],
        };
        let mask = self.in_pass(pass, |ex| {
            ex.run_pixel(&[inst], &frame_px, false, true, input.scale)
        })?;
        self.eng.range_masks.fetch_add(1, Ordering::Relaxed);
        if self.pass.switches.caching {
            let bytes = img_bytes(&mask);
            self.eng
                .caches
                .put(key, mask.clone(), bytes, &self.ctx.hold);
        }
        Ok(mask)
    }

    pub(super) fn range_mask(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        guide: &FramePixels,
    ) -> Result<Img> {
        let (input_key, frame, scale) = self.range_input_parts(ms);
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let analysis_key: Key<RangeMaskKey> = input_key.derive(self.res.instance_key(inst));
        let mask = if let Some(m) = self.range_masks.get(&inst.id()).cloned() {
            m
        } else if let Some(m) = self.eng.caches.get(&analysis_key, &self.ctx.hold) {
            self.range_masks.insert(inst.id(), (*m).clone());
            (*m).clone()
        } else {
            let input = self.range_input(ms, input_key, frame, scale)?;
            let m = self.range_layer_mask(ms, inst, &input)?;
            self.range_masks.insert(inst.id(), m.clone());
            m
        };
        if render <= scale {
            return self.sample_range_mask(guide, &mask, scale.per_nonzero(render));
        }
        let ratio = scale.per_nonzero(render);
        let radius = self.range_radius(ratio);
        let response = FramePixels {
            img: self.run_pixel(&[inst], guide, false, true, self.pass.scale)?,
            ..guide.clone()
        };
        self.eng.range_guided.fetch_add(1, Ordering::Relaxed);
        self.guided_range_mask(guide, &mask, &response, ratio, radius)
    }

    fn sample_range_mask(&mut self, guide: &FramePixels, mask: &Img, ratio: f32) -> Result<Img> {
        let out = self.texture(guide.img.size, wgpu::TextureFormat::R32Float, "range mask");
        let input = FramePixels {
            img: mask.clone(),
            frame: guide.frame,
            origin: [0, 0],
        };
        self.internal(
            RangeSampleParams {
                analysis_px_per_render_px: ratio,
            },
            &input,
            self.site_of(guide, self.pass.scale),
            &[Res::Tex(&out)],
            out.size,
        )?;
        Ok(out)
    }

    fn guided_scratch(&mut self, size: crate::geom::Size) -> (Img, Img) {
        let key = (size.w, size.h);
        if let Some((a, b)) = self.range_scratch.get(&key) {
            return (a.clone(), b.clone());
        }
        let a = self.texture(size, crate::wgsl::WORKING, "range moments");
        let b = self.texture(size, crate::wgsl::WORKING, "range moments");
        self.range_scratch.insert(key, (a.clone(), b.clone()));
        (a, b)
    }

    fn guided_range_mask(
        &mut self,
        guide: &FramePixels,
        mask: &Img,
        response: &FramePixels,
        ratio: f32,
        r: i32,
    ) -> Result<Img> {
        let site = self.site_of(guide, self.pass.scale);
        let (moments, blurred) = self.guided_scratch(guide.img.size);
        self.internal(
            GuidedInitParams {
                analysis_px_per_render_px: ratio,
            },
            response,
            site,
            &[Res::Tex(mask), Res::Tex(&moments)],
            moments.size,
        )?;
        let a = FramePixels {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedBoxHParams { radius: r },
            &a,
            site,
            &[Res::Tex(&blurred)],
            blurred.size,
        )?;
        let b = FramePixels {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedMomentsVParams {
                radius: r,
                eps: RANGE_GUIDE_EPS,
            },
            &b,
            site,
            &[Res::Tex(&moments)],
            moments.size,
        )?;
        let c = FramePixels {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedBoxHParams { radius: r },
            &c,
            site,
            &[Res::Tex(&blurred)],
            blurred.size,
        )?;
        let out = self.texture(guide.img.size, wgpu::TextureFormat::R32Float, "range mask");
        let d = FramePixels {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedAbVParams { radius: r },
            &d,
            site,
            &[Res::Tex(&response.img), Res::Tex(&out)],
            out.size,
        )?;
        Ok(out)
    }

    fn get_or_build_analysis_base(&mut self, reader: AnalysisReader) -> Result<Img> {
        let scale = self.pass.scale;
        let key: Key<AnalysisBaseKey> = self.proxy_content().derive((scale.bits(), reader));
        if let Some(img) = self.eng.caches.analysis_base(&key, reader, &self.ctx.hold) {
            return Ok(img);
        }
        let frame = source_frame(self.pass.src.size);
        let full = self.padded_px(frame, scale);
        let base = self.texture_a_cache_keeps(full.size(), ANALYSIS_BASE_FORMAT, "analysis base");
        match self.cached_proxy_at_least(scale) {
            Some((proxy, proxy_scale)) => {
                self.downsample_proxy(&proxy, proxy_scale, &base, full, scale)?
            }
            None => self.develop_into(&base, full, scale)?,
        }
        self.eng.caches.keep_analysis_base(
            AnalysisBase {
                key,
                reader,
                img: base.clone(),
            },
            &self.ctx.hold,
        );
        Ok(base)
    }
}
