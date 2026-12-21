use super::*;

use super::plate::MatteSplit;

pub(super) struct EvaluatedMask {
    mask: Img,
    matte_split: Option<MatteSplit>,
}

#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    dabs: Arc<[[f32; DAB_LEN]]>,
}

pub(crate) const MAX_FUSED: usize = 8;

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
    let disc = |x: f32, y: f32, r: f32| {
        Region::from_bounds(
            px(x - r).floor() as i32 - 1,
            px(y - r).floor() as i32 - 1,
            px(x + r).ceil() as i32 + 1,
            px(y + r).ceil() as i32 + 1,
        )
    };
    dabs.iter()
        .map(|&[x, y, r, _, _, _, from_x, from_y]| disc(x, y, r).union(disc(from_x, from_y, r)))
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
            return self.run_dabs(inst, def, &brush.strokes, input, input_key);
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
            _ => self.run_graph(inst, input, None, self.pass.scale, input_key)?,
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
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        let region = input.region();
        let image_under = def.brush_reads_image(inst.params()).then_some(input_key);
        let caching = self.pass.switches.caching && image_under.is_none_or(|k| k.is_some());
        let uniform_bytes = self.pass.plan.uniforms.of(inst).to_vec();
        let at = param_offset(&def.params, param).expect("a tool's dab param is one of its params");
        let whole_stroke = CoreDataRef::read_at(&uniform_bytes, at);
        let (first, count) = (whole_stroke.offset as usize, whole_stroke.count as usize);
        let data = &self.pass.plan.uniforms.res.data[first..first + count * DAB_LEN];
        let dabs: Arc<[[f32; DAB_LEN]]> = bytemuck::cast_slice(data).into();

        let others: Vec<_> = inst.params().iter().filter(|(k, _)| *k != param).collect();
        let raster_inputs = (
            (
                inst.id(),
                inst.tool(),
                def.version,
                inst.opacity(),
                inst.blend(),
            ),
            others,
            (input.frame.pt, self.pass.scale.bits(), region),
        );
        let raster_key: Key<MaskLayerKey> = match image_under.flatten() {
            Some(image) => image.derive(raster_inputs),
            None => self.pass.inputs.working.key(raster_inputs),
        };
        let cached = caching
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
        let image_under_each_dab = if image_under.is_some() && looks_under_its_dabs(&unit) {
            let key = ShaderUnitKey::ImageUnderDabs(ToolVersion::of(def));
            let looks_under_a_dab = self.eng.unit(key, || image_under_dabs_unit(def))?;
            let found = self.texture(
                Size::new(DAB_CHUNK as u32, 1),
                crate::wgsl::WORKING,
                "image under dabs",
            );
            Some((looks_under_a_dab, found))
        } else {
            None
        };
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
                crate::wgsl::put_block(&mut chunk_uniforms, at, &chunk_of_the_stroke);
                let g1 = Self::g1(&defs, &bufs, &blobs);
                let site = self.site_of(input, self.pass.scale);
                let image = Input {
                    img: &input.img,
                    origin: r.origin(),
                };
                if let Some((looks_under_a_dab, found)) = &image_under_each_dab {
                    self.dispatch(
                        looks_under_a_dab,
                        &[inst],
                        image,
                        site,
                        Binds {
                            staged_params: Some(&chunk_uniforms),
                            image_under_dabs: None,
                            g1: &g1[1..],
                            g2: &[Res::Tex(found)],
                        },
                        Size::new(n as u32, 1),
                    );
                }
                self.dispatch(
                    &unit,
                    &[inst],
                    image,
                    site,
                    Binds {
                        staged_params: Some(&chunk_uniforms),
                        image_under_dabs: image_under_each_dab.as_ref().map(|(_, found)| found),
                        g1: &g1[1..],
                        g2: &[Res::Tex(&acc)],
                    },
                    r.size(),
                );
            }
            done += n;
        }
        if caching {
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
    ) -> Result<EvaluatedMask> {
        let matte_at = match self.decontaminates(ms)? {
            true => self.matte_layer(mask)?,
            false => None,
        };
        let mut acc: Option<Img> = None;
        let mut matte_split: Option<MatteSplit> = None;
        let res = self.res;
        let running = (mask.layers.iter().enumerate()).filter(|(_, l)| !res.noop(&l.source));
        for (at, layer) in running {
            let def = self.res.tool(&layer.source)?;
            let m = self.mask_source(ms, &layer.source, def, input, input_key)?;
            let params = MaskCombineParams {
                mode: layer.combine.code(),
                density: layer.density,
                has_layers_before: acc.is_some() as u32,
                invert: layer.invert as u32,
            };
            matte_split = match matte_split {
                Some(split) => Some(MatteSplit {
                    selects_fore: self.combined(Some(&split.selects_fore), &m, params, input)?,
                    selects_back: self.combined(Some(&split.selects_back), &m, params, input)?,
                    matte: split.matte,
                }),
                None if matte_at == Some(at) => {
                    let no_subject = self.zeroed_texture(
                        input.img.size,
                        wgpu::TextureFormat::R32Float,
                        "no subject",
                    );
                    let with_the_matte_at = |subject_share_is_one: bool| MaskCombineParams {
                        invert: (layer.invert != subject_share_is_one) as u32,
                        ..params
                    };
                    Some(MatteSplit {
                        selects_fore: self.combined(
                            acc.as_ref(),
                            &no_subject,
                            with_the_matte_at(true),
                            input,
                        )?,
                        selects_back: self.combined(
                            acc.as_ref(),
                            &no_subject,
                            with_the_matte_at(false),
                            input,
                        )?,
                        matte: m.clone(),
                    })
                }
                None => None,
            };
            acc = Some(self.combined(acc.as_ref(), &m, params, input)?);
        }
        let mut acc = match acc {
            Some(a) => a,
            None => {
                self.zeroed_texture(input.img.size, wgpu::TextureFormat::R32Float, "empty mask")
            }
        };
        let res = self.res;
        for m in mask.modifiers.iter().filter(|m| !res.noop(m)) {
            acc = self.run_graph(m, input, Some(&acc), self.pass.scale, None)?;
        }
        Ok(EvaluatedMask {
            mask: acc,
            matte_split,
        })
    }

    fn combined(
        &mut self,
        before: Option<&Img>,
        layer: &Img,
        params: MaskCombineParams,
        input: &FramePixels,
    ) -> Result<Img> {
        assert_eq!(
            params.has_layers_before != 0,
            before.is_some(),
            "a combine reads the layers before exactly when there are some"
        );
        let out = self.texture(input.img.size, wgpu::TextureFormat::R32Float, "mask");
        let site = self.site_of(input, self.pass.scale);
        self.internal(
            params,
            input,
            site,
            &[
                Res::Tex(before.unwrap_or(layer)),
                Res::Tex(layer),
                Res::Tex(&out),
            ],
            out.size,
        )?;
        Ok(out)
    }

    fn stack_input_under(
        &mut self,
        ms: &MaskStack,
        evaluated: Option<&EvaluatedMask>,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<(FramePixels, Option<Key<FrameKey>>)> {
        let Some(split) = evaluated.and_then(|e| e.matte_split.as_ref()) else {
            return Ok((input.clone(), input_key.cloned()));
        };
        let plate_key = self.plate_key(&ms.mask);
        let raster_key = input_key.map(|k| k.derive::<MaskLayerKey>(plate_key));
        let cached = (raster_key.as_ref()).and_then(|k| self.eng.caches.get(k, &self.ctx.hold));
        let plate = match cached {
            Some(hit) => hit.img.clone(),
            None => {
                let plate = self.plate(input, split, ms.mask.invert)?;
                if let Some(k) = raster_key {
                    self.layer_put(k, &plate, Arc::new([]));
                }
                plate
            }
        };
        Ok((
            FramePixels {
                img: plate,
                ..input.clone()
            },
            input_key.map(|k| k.then(plate_key)),
        ))
    }

    pub(super) fn entries_read_coverage(&self, entries: &[StackEntry]) -> Result<bool> {
        for e in entries {
            let reads = match e {
                StackEntry::Tool(t) => {
                    self.res.runs(t)
                        && (self.res.tool(t)?.kind.graph()).is_some_and(|g| g.reads_coverage())
                }
                StackEntry::Masked(ms) => ms.enabled && self.entries_read_coverage(ms.entries())?,
            };
            if reads {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn masked_entries(
        &mut self,
        ms: &MaskStack,
        mask: Option<&Img>,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        let covering = match mask {
            Some(mask) if self.entries_read_coverage(ms.entries())? => mask,
            _ => return self.stack(ms.entries(), input.clone(), input_key),
        };
        let around = self.pass.coverage.clone();
        let covered = self.coverage_within(around.as_ref(), covering, ms.mask.invert, input)?;
        let key_under_the_mask = input_key.map(|k| k.then(self.res.mask_stack_key(ms)));
        self.pass.coverage = Some(covered);
        let flow = self.stack(ms.entries(), input.clone(), key_under_the_mask.as_ref());
        self.pass.coverage = around;
        flow
    }

    fn coverage_within(
        &mut self,
        around: Option<&Img>,
        mask: &Img,
        invert: bool,
        input: &FramePixels,
    ) -> Result<Img> {
        let out = self.texture(mask.size, wgpu::TextureFormat::R32Float, "coverage");
        let combine = match around {
            Some(_) => Combine::Intersect,
            None => Combine::Add,
        };
        self.internal(
            MaskCombineParams {
                mode: combine.code(),
                density: 1.0,
                has_layers_before: around.is_some() as u32,
                invert: invert as u32,
            },
            input,
            self.site_of(input, self.pass.scale),
            &[
                Res::Tex(around.unwrap_or(mask)),
                Res::Tex(mask),
                Res::Tex(&out),
            ],
            out.size,
        )?;
        Ok(out)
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
            let needs_the_mask =
                self.entries_read_coverage(ms.entries())? || self.decontaminates(ms)?;
            let evaluated = match needs_the_mask {
                true => Some(self.eval_mask(ms, &ms.mask, input, input_key)?),
                false => None,
            };
            let (under, under_key) =
                self.stack_input_under(ms, evaluated.as_ref(), input, input_key)?;
            let mask = evaluated.as_ref().map(|e| &e.mask);
            return self.masked_entries(ms, mask, &under, under_key.as_ref());
        }
        let asked = stop.and_then(Stop::mask) == Some(ms.id);
        if self.res.entries_noop(ms.entries()) && !asked {
            return Ok(Flow::Done(input.clone()));
        }
        let evaluated = self.eval_mask(ms, &ms.mask, input, input_key)?;
        if asked {
            return Ok(Flow::Stopped(FramePixels {
                img: evaluated.mask,
                ..input.clone()
            }));
        }
        let (under, under_key) = self.stack_input_under(ms, Some(&evaluated), input, input_key)?;
        let mask = &evaluated.mask;
        let inner = match self.masked_entries(ms, Some(mask), &under, under_key.as_ref())? {
            Flow::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "ministack");
        let site = self.site_of(input, self.pass.scale);
        match evaluated.matte_split {
            Some(_) => self.internal(
                MaskMixPlateParams {
                    opacity: ms.opacity,
                    invert: ms.mask.invert as u32,
                },
                input,
                site,
                &[
                    Res::Tex(&inner.img),
                    Res::Tex(mask),
                    Res::Tex(&under.img),
                    Res::Tex(&out),
                ],
                out.size,
            )?,
            None => self.internal(
                MaskMixParams {
                    opacity: ms.opacity,
                    invert: ms.mask.invert as u32,
                },
                input,
                site,
                &[Res::Tex(&inner.img), Res::Tex(mask), Res::Tex(&out)],
                out.size,
            )?,
        }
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
