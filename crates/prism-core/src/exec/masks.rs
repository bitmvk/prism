use super::*;

#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    dabs: Arc<[[f32; DAB_LEN]]>,
}

const DAB_CHUNK: usize = 64;

pub(super) const MAX_FUSED: usize = 8;

fn dab_chunk(dabs: &[[f32; DAB_LEN]]) -> usize {
    dabs.windows(2)
        .take(DAB_CHUNK - 1)
        .take_while(|w| {
            let at = |d: &[f32; DAB_LEN]| Pt::new(d[0], d[1]);
            const MIN_RUN_RADIUS: f32 = 1e-4;
            at(&w[0]).dist(at(&w[1])) <= w[0][2].max(MIN_RUN_RADIUS)
        })
        .count()
        + 1
}

fn dab_bounds(dabs: &[[f32; DAB_LEN]], k: f32) -> Region {
    const DAB_PX_LIMIT: f32 = 1e7;
    let px = |v: f32| (v * k).clamp(-DAB_PX_LIMIT, DAB_PX_LIMIT);
    dabs.iter()
        .map(|&[x, y, r, ..]| {
            Region::from_bounds(
                px(x - r).floor() as i32 - 1,
                px(y - r).floor() as i32 - 1,
                px(x + r).ceil() as i32 + 1,
                px(y + r).ceil() as i32 + 1,
            )
        })
        .reduce(Region::union)
        .unwrap_or(Region::new(0, 0, 0, 0))
}

impl<'a> Exec<'a> {
    fn mask_source(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        def: &Tool,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        if let Some(brush) = def.brush() {
            return self.run_dabs(inst, def, &brush.strokes, input);
        }
        let key = input_key.map(|k| k.derive::<MaskLayerKey>(self.res.instance_key(inst)));
        if let Some(k) = &key
            && let Some(hit) = self.eng.caches.get(k, &self.ctx.hold)
        {
            return Ok(hit.img.clone());
        }
        let img = match &def.kind {
            ToolKind::RangeMask { .. } => self.range_mask(ms, inst, input)?,
            kind if kind.is_pixel_shader() => {
                self.run_pixel(&[inst], input, false, true, self.pass.scale)?
            }
            _ => self.run_graph(inst, input, None, self.pass.scale)?,
        };
        if let Some(k) = key {
            self.layer_put(k, &img, Arc::new([]));
        }
        Ok(img)
    }

    fn layer_put(&self, key: Key<MaskLayerKey>, img: &Img, dabs: Arc<[[f32; DAB_LEN]]>) {
        let bytes = img_bytes(img) + size_of_val(&*dabs) as u64;
        let raster = LayerRaster {
            img: img.clone(),
            dabs,
        };
        self.eng.caches.put(key, raster, bytes, &self.ctx.hold);
    }

    fn run_dabs(
        &mut self,
        inst: &Instance,
        def: &Tool,
        param: &str,
        input: &FramePixels,
    ) -> Result<Img> {
        let region = input.region();
        let uniform_bytes = self.pass.plan.uniforms.of(inst).to_vec();
        let at = param_offset(&def.params, param).expect("a tool's dab param is one of its params");
        let whole_stroke = CoreDataRef::read_at(&uniform_bytes, at);
        let (first, count) = (whole_stroke.offset as usize, whole_stroke.count as usize);
        let data = &self.pass.plan.uniforms.res.data[first..first + count * DAB_LEN];
        let dabs: Arc<[[f32; DAB_LEN]]> = bytemuck::cast_slice(data).into();

        let others: Vec<_> = inst.params().iter().filter(|(k, _)| *k != param).collect();
        let raster_key: Key<MaskLayerKey> = self.pass.inputs.working.key((
            (
                inst.id(),
                inst.tool(),
                def.version,
                inst.opacity(),
                inst.blend(),
            ),
            others,
            (input.frame.pt, self.pass.scale.bits(), region),
        ));
        let cached = self
            .pass
            .switches
            .caching
            .then(|| self.eng.caches.get(&raster_key, &self.ctx.hold))
            .flatten()
            .filter(|c| dabs.starts_with(&c.dabs));
        if let Some(c) = &cached
            && c.dabs.len() == dabs.len()
        {
            return Ok(c.img.clone());
        }
        let acc = self.zeroed_texture(region.size(), wgpu::TextureFormat::R32Float, "dabs");
        let mut done = 0;
        if let Some(c) = cached {
            self.work.copy(&c.img, &acc, [0, 0]);
            done = c.dabs.len();
        }
        let defs = [(def, inst)];
        let unit = self
            .eng
            .unit(ShaderUnitKey::Dabs(ToolVersion::of(def)), || dab_unit(def))?;
        let (bufs, blobs) = self.tool_binds(&defs);
        let mut chunk_uniforms = uniform_bytes.clone();
        while done < dabs.len() {
            let n = dab_chunk(&dabs[done..]);
            let chunk = &dabs[done..done + n];
            let r = dab_bounds(chunk, self.pass.scale.render_px_per_pt(self.pass.long_edge))
                .intersect(region);
            if !r.is_empty() {
                let chunk_of_the_stroke = CoreDataRef {
                    offset: (first + done * DAB_LEN) as u32,
                    count: n as u32,
                    ..whole_stroke
                };
                chunk_of_the_stroke.write_at(&mut chunk_uniforms, at);
                let g1 = Self::g1(&defs, &bufs, &blobs);
                let out = self.texture(r.size(), acc.format(), "dab chunk");
                let site = self.site_of(input, self.pass.scale);
                self.dispatch(
                    &unit,
                    &[inst],
                    Input {
                        img: &input.img,
                        origin: r.origin(),
                    },
                    site,
                    Binds {
                        staged_params: Some(&chunk_uniforms),
                        g1: &g1[1..],
                        g2: &[Res::Tex(&acc), Res::Tex(&out)],
                    },
                    out.size,
                );
                self.work.copy(&out, &acc, [r.x - region.x, r.y - region.y]);
            }
            done += n;
        }
        if self.pass.switches.caching {
            self.layer_put(raster_key, &acc, dabs);
        }
        Ok(acc)
    }

    fn eval_mask(
        &mut self,
        ms: &MaskStack,
        mask: &Mask,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        let mut acc: Option<Img> = None;
        let site = self.site_of(input, self.pass.scale);
        let res = self.res;
        for layer in mask.layers.iter().filter(|l| !res.noop(&l.source)) {
            let def = self.res.tool(&layer.source)?;
            let m = self.mask_source(ms, &layer.source, def, input, input_key)?;
            let out = self.texture(input.img.size, wgpu::TextureFormat::R32Float, "mask");
            let params = MaskCombineParams {
                mode: layer.combine.code(),
                density: layer.density,
                has_layers_before: acc.is_some() as u32,
                invert: layer.invert as u32,
            };
            let a = acc.as_ref().unwrap_or(&m);
            self.internal(
                params,
                input,
                site,
                &[Res::Tex(a), Res::Tex(&m), Res::Tex(&out)],
                out.size,
            )?;
            acc = Some(out);
        }
        let mut acc = match acc {
            Some(a) => a,
            None => {
                self.zeroed_texture(input.img.size, wgpu::TextureFormat::R32Float, "empty mask")
            }
        };
        let res = self.res;
        for m in mask.modifiers.iter().filter(|m| !res.noop(m)) {
            acc = self.run_graph(m, input, Some(&acc), self.pass.scale)?;
        }
        Ok(acc)
    }

    pub(super) fn run_mask_stack(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        let stop = self.pass.stop;
        if stop == Some(Stop::Before(ms.id)) {
            return Ok(Flow::Stopped(input.clone()));
        }
        if stops_inside(stop, ms) {
            return self.stack(ms.entries(), input.clone(), input_key);
        }
        let asked = stop.and_then(Stop::mask) == Some(ms.id);
        if self.res.entries_noop(ms.entries()) && !asked {
            return Ok(Flow::Done(input.clone()));
        }
        let mask = self.eval_mask(ms, &ms.mask, input, input_key)?;
        if asked {
            return Ok(Flow::Stopped(FramePixels {
                img: mask,
                ..input.clone()
            }));
        }
        let inner = match self.stack(ms.entries(), input.clone(), input_key)? {
            Flow::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "ministack");
        let site = self.site_of(input, self.pass.scale);
        self.internal(
            MaskMixParams {
                opacity: ms.opacity,
                invert: ms.mask.invert as u32,
            },
            input,
            site,
            &[Res::Tex(&inner.img), Res::Tex(&mask), Res::Tex(&out)],
            out.size,
        )?;
        let f = FramePixels {
            img: out,
            ..input.clone()
        };
        if self.pass.stop == Some(Stop::After(ms.id)) {
            return Ok(Flow::Stopped(f));
        }
        Ok(Flow::Done(f))
    }

    pub(super) fn finish_mask(
        &mut self,
        mut mask: FramePixels,
        id: InstanceId,
        tile: Region,
        into_final_frame: bool,
    ) -> Result<FramePixels> {
        let (invert, above) = self.geometry_above(id)?;
        if into_final_frame && let Some(last) = above.last() {
            let top = crate::edit::index_of_entry(self.rec().stack(), last.id());
            let region = match (top, &self.pass.reqs) {
                (Some(i), Some(r)) => r.need_out[i],
                _ => mask.region(),
            };
            mask = self.run_geometry(
                &above,
                &mask,
                self.pass.plan.layout.frames_out[&last.id()],
                region,
            )?;
        }
        let out = self.texture(tile.size(), wgpu::TextureFormat::R32Float, "mask");
        let site = Site {
            region: tile,
            ..self.site_of(&mask, self.pass.scale)
        };
        self.internal(
            MaskFinishParams {
                invert: invert as u32,
            },
            &mask,
            site,
            &[Res::Tex(&out)],
            out.size,
        )?;
        Ok(FramePixels {
            img: out,
            frame: mask.frame,
            origin: tile.origin(),
        })
    }
}
