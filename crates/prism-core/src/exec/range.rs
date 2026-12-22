use super::*;

#[derive(Clone)]
pub(crate) struct RangeInput {
    pub img: Img,
    pub prefilter: Img,
    pub frame: FrameExtent,
    pub scale: ReadScale,
    pub key: Key<RangeInputKey>,
}

const ANALYSIS_BASE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PREFILTER_COEFFICIENTS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const ANALYSIS_PX_PER_ANALYSIS_PX: f32 = 1.0;

impl<'a> Exec<'a> {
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
        let pass = self.sub_pass(src.clone(), scale, developed, Switches::direct_from(None))?;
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
            self.ctx.analysis_develop,
            self.pass.plan.layout.host_data.generation(),
        )
        .derive((
            scale.bits(),
            canon.size,
            self.pass.shared_content_tools_may_read,
        ));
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
            let size = frame.px(canon.size.long_edge() as f32, scale);
            let dst =
                self.texture_a_cache_keeps(size, wgpu::TextureFormat::Rgba16Float, "range input");
            self.submit();
            let pass = self.sub_pass(
                canon.clone(),
                scale,
                Stop::Before(ms.id),
                Switches::direct_from(Some((base, scale)))
                    .keeping_the_analysis_before(self.pass.switches.live),
            )?;
            let prefilter = self.in_sub_pass(pass, |ex| {
                let out = ex.whole_out();
                ex.each_tile(out, |ex, frame_px, rect| {
                    ex.stamp_into(frame_px, &dst, rect)
                })?;
                ex.prefilter_coefficients(&dst, frame, scale)
            })?;
            let input = RangeInput {
                img: dst,
                prefilter,
                frame,
                scale,
                key: key.clone(),
            };
            if self.pass.switches.caching {
                let bytes = img_bytes(&input.img) + img_bytes(&input.prefilter);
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
        let pass = self.sub_pass(
            self.canonical(),
            input.scale,
            Stop::Before(ms.id),
            Switches::direct_from(None),
        )?;
        let frame_px = FramePixels {
            img: input.img.clone(),
            frame: input.frame,
            origin: [0, 0],
        };
        let mask = self.in_pass(pass, |ex| {
            let smoothed = FramePixels {
                img: ex.prefiltered(&frame_px, &input.prefilter, ANALYSIS_PX_PER_ANALYSIS_PX)?,
                ..frame_px.clone()
            };
            ex.run_pixel(&[inst], &smoothed, false, true, input.scale)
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
        let ratio = scale.per_nonzero(render);
        if render > scale {
            let input = self.range_input(ms, input_key, frame, scale)?;
            let smoothed = self.prefiltered_guide(ms, guide, &input, ratio)?;
            self.eng
                .range_full_resolution_keys
                .fetch_add(1, Ordering::Relaxed);
            return self.run_pixel(&[inst], &smoothed, false, true, self.pass.scale);
        }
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
        self.sample_range_mask(guide, &mask, ratio)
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

    fn prefiltered_guide(
        &mut self,
        ms: &MaskStack,
        guide: &FramePixels,
        input: &RangeInput,
        ratio: f32,
    ) -> Result<FramePixels> {
        let at = (guide.region(), self.pass.scale.bits());
        let img = match self.range_prefiltered.get(&ms.id) {
            Some((built_at, img)) if *built_at == at => img.clone(),
            _ => {
                let img = self.prefiltered(guide, &input.prefilter, ratio)?;
                self.range_prefiltered.insert(ms.id, (at, img.clone()));
                img
            }
        };
        Ok(FramePixels {
            img,
            ..guide.clone()
        })
    }

    fn prefiltered(&mut self, guide: &FramePixels, coefficients: &Img, ratio: f32) -> Result<Img> {
        let out = self.texture(guide.img.size, crate::wgsl::WORKING, "range prefiltered");
        self.internal(
            RangePrefilterApplyParams {
                analysis_px_per_render_px: ratio,
            },
            guide,
            self.site_of(guide, self.pass.scale),
            &[Res::Tex(coefficients), Res::Tex(&out)],
            out.size,
        )?;
        Ok(out)
    }

    fn prefilter_coefficients(
        &mut self,
        analysis: &Img,
        frame: FrameExtent,
        scale: ReadScale,
    ) -> Result<Img> {
        let over = |img: &Img| FramePixels {
            img: img.clone(),
            frame,
            origin: [0, 0],
        };
        let site = self.site_of(&over(analysis), scale);
        let size = analysis.size;
        let radius = RANGE_PREFILTER_RADIUS_ANALYSIS_PX;
        let moments = self.texture(size, crate::wgsl::WORKING, "range prefilter moments");
        self.internal(
            RangePrefilterMomentsHParams { radius },
            &over(analysis),
            site,
            &[Res::Tex(&moments)],
            size,
        )?;
        let gain = self.texture(size, crate::wgsl::WORKING, "range prefilter gain");
        self.internal(
            RangePrefilterSolveVParams {
                radius,
                eps: RANGE_PREFILTER_EPS,
            },
            &over(&moments),
            site,
            &[Res::Tex(&gain)],
            size,
        )?;
        let gain_across = self.texture(size, crate::wgsl::WORKING, "range prefilter gain");
        self.internal(
            RangePrefilterCoefficientsHParams { radius },
            &over(&gain),
            site,
            &[Res::Tex(&gain_across)],
            size,
        )?;
        let coefficients = self.texture_a_cache_keeps(
            size,
            PREFILTER_COEFFICIENTS_FORMAT,
            "range prefilter coefficients",
        );
        self.internal(
            RangePrefilterCoefficientsVParams { radius },
            &over(&gain_across),
            site,
            &[Res::Tex(&coefficients)],
            size,
        )?;
        Ok(coefficients)
    }

    fn get_or_build_analysis_base(&mut self, reader: AnalysisReader) -> Result<Img> {
        let scale = self.pass.scale;
        let key: Key<AnalysisBaseKey> = self.proxy_content().derive((scale.bits(), reader));
        let develop = self.ctx.analysis_develop;
        let kept = (self.eng.caches)
            .analysis_base(&key, reader, develop, &self.ctx.hold)
            .or_else(|| self.ctx.base_only_this_render_reads(&key));
        if let Some(img) = kept {
            return Ok(img);
        }
        let frame = source_frame(self.pass.src.size);
        let full = self.padded_px(frame, scale);
        let base = self.texture_a_cache_keeps(full.size(), ANALYSIS_BASE_FORMAT, "analysis base");
        let proxy = match develop {
            AnalysisDevelop::DirectOrFromACachedProxy => self.cached_proxy_at_least(scale),
            AnalysisDevelop::AlwaysDirect => None,
        };
        let developed_directly = proxy.is_none();
        match proxy {
            Some((proxy, proxy_scale)) => {
                self.downsample_proxy(&proxy, proxy_scale, &base, full, scale)?
            }
            None => self.develop_into(&base, full, scale)?,
        }
        match develop {
            AnalysisDevelop::DirectOrFromACachedProxy => self.eng.caches.keep_analysis_base(
                AnalysisBase {
                    key,
                    reader,
                    developed_directly,
                    img: base.clone(),
                },
                &self.ctx.hold,
            ),
            AnalysisDevelop::AlwaysDirect => {
                self.ctx.keep_base_from_other_renders(key, base.clone());
            }
        }
        Ok(base)
    }
}
