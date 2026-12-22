use super::dispatch::InsideTheResample;
use super::*;

pub(super) fn proxy_fits(size: Size, scale: f32, max_side: u32, cap: u64) -> bool {
    let full =
        padded(source_frame(size).px(size.long_edge() as f32, ReadScale::from_policy(scale)));
    full.w.max(full.h) as u32 <= max_side && full.w as u64 * full.h as u64 * 8 <= cap
}

pub(super) fn largest_proxy_scale(size: Size, want: f32, max_side: u32, cap: u64) -> f32 {
    if proxy_fits(size, want, max_side, cap) {
        return want;
    }
    let long = size.long_edge() as f32;
    let area = size.w as f32 * size.h as f32;
    let by_bytes = ((cap / 8) as f32 / area).sqrt() * long;
    let max_long_px = (want * long).min(by_bytes + 1.0).min(max_side as f32) as u32;
    (1..=max_long_px)
        .rev()
        .map(|px| px as f32 / long)
        .find(|&s| proxy_fits(size, s, max_side, cap))
        .unwrap_or(NO_PROXY_SCALE)
}

const PROXY_UPSAMPLE_MIN: f32 = 0.5;
const CHUNKS_PAY_FROM_SRC_PX_PER_RENDER_PX: f32 = 2.0;
const FUSING_PAYS_UP_TO_SRC_PX_PER_RENDER_PX: f32 = 12.0;

const NO_PROXY_SCALE: f32 = 0.0;

const MOSAIC: &str = "mosaic";

enum MosaicStep<'t> {
    ReadBy(&'t [Instance]),
    WhiteBalancedAfter(&'t [Instance]),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UploadedAs {
    TheSourceStoresIt,
    WhiteBalancedMosaic,
    LinearTexelsOfItsCodes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resampling {
    ThroughTheWarp,
    InChunks,
    TexelByTexel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UploadsKept {
    ForLaterRenders,
    ForThisTile,
}

pub(crate) fn proxy_step(scale: f32) -> f32 {
    if !(scale > 0.0 && scale.is_finite()) {
        return scale;
    }
    const STEP_ROUNDING_EPS: f32 = 1e-4;
    let k = (2.0 * scale.log2() - STEP_ROUNDING_EPS).ceil();
    2f32.powf(k * 0.5).min(1.0)
}

pub(super) fn proxy_reusable(cached: f32, scale: f32, develop: f32) -> bool {
    cached >= develop || (scale < develop && cached >= scale * PROXY_UPSAMPLE_MIN)
}

pub(super) fn proxy_too_dense(cached: f32, develop: f32) -> bool {
    cached > proxy_step(develop) * std::f32::consts::SQRT_2 * 1.001
}

pub(crate) fn proxy_content_key(
    working_inputs: &WorkingInputs,
    res: RunView,
) -> Key<ProxyContentKey> {
    let hash_without_id = |i: &Instance| {
        (
            i.tool(),
            i.tool_version(),
            res.runs(i),
            i.params(),
            i.opacity(),
            i.blend(),
        )
            .content_hash()
    };
    let raw_ignoring_ids = res.record().raw().map_or(0, |r| {
        r.tools.iter().fold(hash_without_id(&r.demosaic), |h, t| {
            mix(h, hash_without_id(t))
        })
    });
    working_inputs.developed_by(raw_ignoring_ids).key(())
}

impl<'a> Exec<'a> {
    pub(super) fn proxy_mode(&self) -> bool {
        self.pass.use_proxy && self.pass.switches.caching
    }

    fn src_px_per_render_px(&self, scale: ReadScale) -> [f32; 2] {
        let src = self.pass.src.size;
        let fpx = source_frame(src).px(self.pass.long_edge, scale);
        [src.w as f32 / fpx.w as f32, src.h as f32 / fpx.h as f32]
    }

    fn resampling_at(&self, scale: ReadScale) -> Resampling {
        let chunks_pay = (self.src_px_per_render_px(scale).iter())
            .all(|&r| r >= CHUNKS_PAY_FROM_SRC_PX_PER_RENDER_PX);
        match &self.pass.plan.layout.warp {
            Some(_) => Resampling::ThroughTheWarp,
            None if chunks_pay && self.gpu().workgroup_barriers_are_cheap() => Resampling::InChunks,
            None => Resampling::TexelByTexel,
        }
    }

    fn fusing_pays_at(&self, scale: ReadScale) -> bool {
        (self.src_px_per_render_px(scale).iter())
            .all(|&r| r <= FUSING_PAYS_UP_TO_SRC_PX_PER_RENDER_PX)
    }

    fn source_uploaded_for(&self, scale: ReadScale) -> UploadedAs {
        match &self.pass.src.pixels {
            SourcePixels::Rgb(_) => UploadedAs::TheSourceStoresIt,
            SourcePixels::Rgb8(_) => match self.resampling_at(scale) {
                Resampling::InChunks => UploadedAs::TheSourceStoresIt,
                _ => UploadedAs::LinearTexelsOfItsCodes,
            },
            SourcePixels::Mosaic(_) => {
                match (self.raw_tools_of_the_pass().iter()).all(|t| self.res.noop(t)) {
                    true => UploadedAs::WhiteBalancedMosaic,
                    false => UploadedAs::TheSourceStoresIt,
                }
            }
        }
    }

    fn upload_format(&self, uploaded: UploadedAs) -> wgpu::TextureFormat {
        match (&self.pass.src.pixels, uploaded) {
            (SourcePixels::Mosaic(_), _) => wgpu::TextureFormat::R32Float,
            (SourcePixels::Rgb8(_), UploadedAs::TheSourceStoresIt) => {
                wgpu::TextureFormat::Rgba8Unorm
            }
            _ => crate::wgsl::WORKING,
        }
    }

    fn upload_source(
        &mut self,
        region: Region,
        uploaded: UploadedAs,
        kept: UploadsKept,
    ) -> Result<Img> {
        let src = self.pass.src.clone();
        let key: Key<UploadKey> =
            (self.pass.inputs.working.source()).key((region, uploaded as u32));
        if let Some(i) = self.eng.caches.get(&key, &self.ctx.hold) {
            return Ok((*i).clone());
        }
        let format = self.upload_format(uploaded);
        let first_x = region.x as usize;
        let img = match &src.pixels {
            SourcePixels::Rgb(_) => self.uploaded(region, format, "source", kept, |y, row| {
                src.read_rgba_row(first_x, y, row);
            }),
            SourcePixels::Rgb8(rgb8) if uploaded == UploadedAs::LinearTexelsOfItsCodes => {
                let codes = self.upload_source(
                    region,
                    UploadedAs::TheSourceStoresIt,
                    UploadsKept::ForThisTile,
                )?;
                self.linearized(codes, &rgb8.lut, region, kept)?
            }
            SourcePixels::Rgb8(rgb8) => {
                self.uploaded(region, format, "source codes", kept, |y, row| {
                    rgb8.write_rgba_codes(y * src.size.w as usize + first_x, row);
                })
            }
            SourcePixels::Mosaic(m) => self.uploaded(region, format, "mosaic", kept, |y, row| {
                src.read_mosaic_row(first_x, y, row);
                if uploaded == UploadedAs::WhiteBalancedMosaic {
                    m.white_balance_row(first_x, y, row);
                }
            }),
        };
        if kept == UploadsKept::ForLaterRenders {
            let bytes = img_bytes(&img);
            self.eng.caches.put(key, img.clone(), bytes, &self.ctx.hold);
        }
        Ok(img)
    }

    fn uploaded<T: bytemuck::Pod + Send>(
        &mut self,
        region: Region,
        format: wgpu::TextureFormat,
        label: &str,
        kept: UploadsKept,
        read_row: impl Fn(usize, &mut [T]) + Sync,
    ) -> Img {
        let img = self.source_texture(region.size(), format, label, kept);
        let first_y = region.y as usize;
        img.fill_rows(self.gpu(), |row, texels| read_row(first_y + row, texels));
        img
    }

    fn source_texture(
        &mut self,
        size: Size,
        format: wgpu::TextureFormat,
        label: &str,
        kept: UploadsKept,
    ) -> Img {
        match kept {
            UploadsKept::ForLaterRenders => self.texture_a_cache_keeps(size, format, label),
            UploadsKept::ForThisTile => self.texture(size, format, label),
        }
    }

    fn uploads_worth_keeping(&self, tiles: &[(Region, Region)], scale: ReadScale) -> UploadsKept {
        let format = self.upload_format(self.source_uploaded_for(scale));
        let texel_bytes = crate::gpu::texel_bytes(format);
        let bytes: u64 = (tiles.iter())
            .map(|(_, read)| TileReads::of(*read).pixels * texel_bytes as u64)
            .sum();
        let fit_together = bytes <= self.eng.caches.share(Store::Uploads);
        match self.pass.switches.caching && fit_together {
            true => UploadsKept::ForLaterRenders,
            false => UploadsKept::ForThisTile,
        }
    }

    fn linearized(
        &mut self,
        codes: Img,
        value_of_each_code: &[f32; 256],
        region: Region,
        kept: UploadsKept,
    ) -> Result<Img> {
        let frame = source_frame(self.pass.src.size);
        let linear = self.source_texture(region.size(), crate::wgsl::WORKING, "source", kept);
        let site = Site {
            frame,
            scale: ReadScale::SOURCE,
            region,
            probe: None,
        };
        let input = FramePixels {
            img: codes,
            frame,
            origin: region.origin(),
        };
        self.internal(
            LinearizeCodesParams {
                value_of_each_code: code_value_rows(value_of_each_code),
            },
            &input,
            site,
            &[Res::Tex(&linear)],
            region.size(),
        )?;
        Ok(linear)
    }

    pub(super) fn base(
        &mut self,
        reqs_base: Region,
        sreg: Region,
        scale: ReadScale,
        kept: UploadsKept,
    ) -> Result<FramePixels> {
        let src = self.pass.src.clone();
        let frame = source_frame(src.size);
        let uploaded = self.source_uploaded_for(scale);
        let full = self.upload_source(sreg, uploaded, kept)?;
        let src_site = Site {
            frame,
            scale: ReadScale::SOURCE,
            region: sreg,
            probe: None,
        };
        let mut linear = FramePixels {
            img: full,
            frame,
            origin: sreg.origin(),
        };
        let out = self.texture(reqs_base.size(), crate::wgsl::WORKING, "base");
        let developed = FramePixels {
            img: out.clone(),
            frame,
            origin: reqs_base.origin(),
        };
        let resampling = self.resampling_at(scale);
        let resample = ResampleInChunksParams {
            source_to_working: src.to_working(&self.rec().working()),
            src_px_per_render_px: self.src_px_per_render_px(scale),
            src_size_full_res_px: [src.size.w as f32, src.size.h as f32],
            render_origin_px: reqs_base.origin(),
        };
        match &src.pixels {
            SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => {}
            SourcePixels::Mosaic(m) => {
                let raw = self
                    .rec()
                    .raw()
                    .expect("validation pairs a mosaic source with a raw block");
                let raw_tools = self.raw_tools_of_the_pass();
                let res = self.res;
                for (k, t) in raw_tools.iter().enumerate().filter(|(_, t)| !res.noop(t)) {
                    let img = match self.res.tool(t)?.kind.graph() {
                        Some(_) => {
                            let key = self.mosaic_key(sreg, MosaicStep::ReadBy(&raw_tools[..k]));
                            self.run_graph(t, &linear, None, ReadScale::SOURCE, Some(&key))?
                        }
                        None => self.run_pixel(&[t], &linear, true, false, ReadScale::SOURCE)?,
                    };
                    linear = FramePixels { img, ..linear };
                }
                if uploaded != UploadedAs::WhiteBalancedMosaic {
                    let wb = self.texture(linear.img.size, wgpu::TextureFormat::R32Float, "wb");
                    self.internal(
                        WbScaleParams { wb: m.wb },
                        &linear,
                        src_site,
                        &[Res::Tex(&wb)],
                        wb.size,
                    )?;
                    linear = FramePixels { img: wb, ..linear };
                }
                let key = self.mosaic_key(sreg, MosaicStep::WhiteBalancedAfter(raw_tools));
                let demosaic = &raw.demosaic;
                let resample_params = resample.bytes();
                let last_pass = (self.fusing_pays_at(scale)
                    && resampling == Resampling::InChunks
                    && self.last_pass_can_run_inside_the_resample(demosaic)?)
                .then_some(InsideTheResample {
                    resample_params: &resample_params,
                    resampled: &out,
                });
                let rgb = self.run_graph_with_its_last_pass(
                    demosaic,
                    &linear,
                    None,
                    ReadScale::SOURCE,
                    Some(&key),
                    last_pass,
                )?;
                if last_pass.is_some() {
                    return Ok(developed);
                }
                linear = FramePixels { img: rgb, ..linear };
            }
        }
        let site = Site {
            frame,
            scale,
            region: reqs_base,
            probe: None,
        };
        let outputs = [Res::Tex(&out)];
        let ResampleInChunksParams {
            source_to_working,
            src_px_per_render_px,
            src_size_full_res_px,
            ..
        } = resample;
        match (&self.pass.plan.layout.warp, &src.pixels) {
            (Some(w), _) => {
                let mut t = [[0.0f32; 4]; WARP_TABLE];
                for (row, k) in t.iter_mut().zip(crate::warp::table(w, WARP_TABLE)) {
                    *row = [k[0], k[1], k[2], 0.0];
                }
                let [w_px, h_px] = src_size_full_res_px;
                let params = ResampleWarpParams {
                    source_to_working,
                    src_px_per_render_px,
                    src_size_full_res_px,
                    centre_src_px: [w.centre[0] * w_px, w.centre[1] * h_px],
                    radius_normalisation_src_px: w.max_radius(src_size_full_res_px),
                    t: UniformArray(t),
                };
                self.internal(params, &linear, site, &outputs, out.size)?;
            }
            (None, SourcePixels::Rgb8(rgb8)) if resampling == Resampling::InChunks => {
                let params = resample.of_codes(&rgb8.lut);
                self.internal(params, &linear, site, &outputs, out.size)?;
            }
            (None, _) if resampling == Resampling::InChunks => {
                self.internal(resample, &linear, site, &outputs, out.size)?;
            }
            (None, _) => {
                let params = ResampleParams {
                    source_to_working,
                    src_px_per_render_px,
                    src_size_full_res_px,
                };
                self.internal(params, &linear, site, &outputs, out.size)?;
            }
        }
        Ok(developed)
    }

    fn raw_tools_of_the_pass(&self) -> &'a [Instance] {
        let tools = (self.rec().raw()).map_or(&[][..], |raw| &raw.tools);
        &tools[..self.pass.raw_tools.min(tools.len())]
    }

    fn mosaic_key(&self, sreg: Region, step: MosaicStep) -> Key<FrameKey> {
        let (white_balanced, tools) = match step {
            MosaicStep::ReadBy(before) => (false, before),
            MosaicStep::WhiteBalancedAfter(tools) => (true, tools),
        };
        let tools_key = (tools.iter()).fold(0, |h, t| mix(h, self.res.instance_key(t)));
        (self.pass.inputs.working).key((
            MOSAIC,
            sreg,
            white_balanced,
            tools_key,
            self.pass.shared_content_raw_tools_may_read,
        ))
    }

    pub(crate) fn base_key(&self, reqs: &Reqs) -> Key<FrameKey> {
        const DEVELOPED_DIRECTLY: u32 = 0;
        let proxy_scale_bits = if self.proxy_mode() {
            self.pass.proxy_scale.bits()
        } else {
            DEVELOPED_DIRECTLY
        };
        self.pass.develop_inputs.key((
            self.pass.scale.bits(),
            proxy_scale_bits,
            reqs.base,
            self.pass.shared_content_tools_may_read,
        ))
    }

    pub(super) fn proxy_content(&self) -> Key<ProxyContentKey> {
        (self.pass.inputs).proxy_content(self.res, self.pass.shared_content_raw_tools_may_read)
    }

    pub(crate) fn proxy_key(&self) -> Key<ProxyKey> {
        self.proxy_content().derive(self.pass.proxy_scale.bits())
    }

    fn develop_tiles(&self, full: Region, scale: ReadScale) -> Result<Vec<(Region, Region)>> {
        let limit = self.eng.max_tile() as i32;
        let preferred = self.eng.preferred_tile().min(self.eng.max_tile()) as i32;
        plan_tiles(
            full,
            preferred,
            limit,
            TileBound::SourceRead,
            |tile| self.source_region_at(tile, scale),
            |source_px| TileReads::of(*source_px),
        )
    }

    pub(super) fn develop(&mut self, full: Region, scale: ReadScale) -> Result<FramePixels> {
        let tiles = self.develop_tiles(full, scale)?;
        let kept = self.uploads_worth_keeping(&tiles, scale);
        if let [(tile, sreg)] = tiles[..] {
            return self.base(tile, sreg, scale, kept);
        }
        let whole = self.texture(full.size(), crate::wgsl::WORKING, "base");
        for (tile, sreg) in tiles {
            let b = self.base(tile, sreg, scale, kept)?;
            let at = [tile.x - full.x, tile.y - full.y];
            self.work.copy(&b.img, &whole, at);
            drop(b);
            self.submit();
            self.ctx.let_waiting_interactive_renders_go_first();
            self.stop_if_stale()?;
        }
        Ok(FramePixels {
            img: whole,
            frame: source_frame(self.pass.src.size),
            origin: full.origin(),
        })
    }

    pub(super) fn develop_into(&mut self, dst: &Img, full: Region, scale: ReadScale) -> Result<()> {
        let tiles = self.develop_tiles(full, scale)?;
        let kept = self.uploads_worth_keeping(&tiles, scale);
        for (tile, sreg) in tiles {
            let b = self.base(tile, sreg, scale, kept)?;
            self.stamp_into(&b, dst, tile)?;
            drop(b);
            self.submit();
            self.ctx.let_waiting_interactive_renders_go_first();
            self.stop_if_stale()?;
        }
        Ok(())
    }

    pub(super) fn get_or_build_proxy(&mut self) -> Result<Img> {
        let slot: ProxySlot = (self.pass.inputs.working.source().id(), self.pass.is_binned);
        let key = self.proxy_key();
        let data_gen = self.pass.plan.layout.host_data.generation();
        let content_key = self.proxy_content();
        enum Found {
            Same(Img),
            Denser(Img, ReadScale),
            Nothing,
        }
        let found = match self.eng.caches.proxy(&slot, &self.ctx.hold) {
            Some(e) if e.key == key => Found::Same(e.img.clone()),
            Some(e) if e.content_key == content_key && e.scale > self.pass.proxy_scale => {
                Found::Denser(e.img.clone(), e.scale)
            }
            _ => Found::Nothing,
        };
        let denser = match found {
            Found::Same(img) => return Ok(img),
            Found::Denser(img, scale) => Some((img, scale)),
            Found::Nothing => None,
        };
        let frame = source_frame(self.pass.src.size);
        let full = self.padded_px(frame, self.pass.proxy_scale);
        let proxy =
            self.texture_a_cache_keeps(full.size(), wgpu::TextureFormat::Rgba16Float, "proxy");
        let developed = denser.is_none();
        if let Some((img, scale)) = denser {
            self.downsample_proxy(&img, scale, &proxy, full, self.pass.proxy_scale)?;
        } else {
            self.develop_into(&proxy, full, self.pass.proxy_scale)?;
        }
        let tool_data_unchanged = self.eng.host_data().generation() == data_gen;
        if tool_data_unchanged {
            self.eng.caches.keep_proxy(
                slot,
                ProxyEntry {
                    key,
                    content_key,
                    scale: self.pass.proxy_scale,
                    img: proxy.clone(),
                },
                &self.ctx.hold,
            );
        }
        if developed {
            self.eng
                .proxy_builds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(proxy)
    }

    pub(super) fn cached_proxy_at_least(&self, scale: ReadScale) -> Option<(Img, ReadScale)> {
        let slot: ProxySlot = (self.pass.inputs.working.source().id(), self.pass.is_binned);
        let entry = self.eng.caches.proxy(&slot, &self.ctx.hold)?;
        (entry.content_key == self.proxy_content() && entry.scale >= scale)
            .then(|| (entry.img.clone(), entry.scale))
    }

    pub(super) fn downsample_proxy(
        &mut self,
        src: &Img,
        src_scale: ReadScale,
        dst: &Img,
        full: Region,
        dst_scale: ReadScale,
    ) -> Result<()> {
        let frame = source_frame(self.pass.src.size);
        let site = Site {
            frame,
            scale: dst_scale,
            region: full,
            probe: None,
        };
        let input = FramePixels {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let params = ProxyDownsampleParams {
            proxy_texel_under_tile_top_left: [0.0, 0.0],
            proxy_px_per_output_px: src_scale.per(dst_scale),
        };
        self.internal(params, &input, site, &[Res::Tex(dst)], full.size())
    }

    pub(super) fn stamp_into(&mut self, src: &FramePixels, dst: &Img, rect: Region) -> Result<()> {
        assert_eq!(
            src.region().intersect(rect),
            rect,
            "a stamp copies only pixels its source frame holds"
        );
        let site = self.site_of(src, self.pass.proxy_scale);
        let [x, y] = src.origin;
        self.internal(
            StampIntoParams {
                read_from: [rect.x - x, rect.y - y],
                write_to: rect.origin(),
            },
            src,
            site,
            &[Res::Tex(dst)],
            rect.size(),
        )
    }

    pub(super) fn base_from_whole(
        &mut self,
        src: &Img,
        src_scale: ReadScale,
        base_region: Region,
    ) -> Result<FramePixels> {
        let frame = source_frame(self.pass.src.size);
        let out = self.texture(base_region.size(), crate::wgsl::WORKING, "base");
        let site = Site {
            frame,
            scale: self.pass.scale,
            region: base_region,
            probe: None,
        };
        let input = FramePixels {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let ratio = src_scale.per(self.pass.scale);
        let params = StampFromProxyParams {
            proxy_texel_under_tile_top_left: [
                base_region.x as f32 * ratio,
                base_region.y as f32 * ratio,
            ],
            proxy_px_per_output_px: ratio,
        };
        self.internal(params, &input, site, &[Res::Tex(&out)], out.size)?;
        Ok(FramePixels {
            img: out,
            frame,
            origin: base_region.origin(),
        })
    }
}
