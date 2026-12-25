use super::*;

use super::flow::KeptResults;
use super::plate::MatteSplit;

pub(super) struct EvaluatedMask {
    mask: Img,
    plate: Option<Img>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LivePart {
    Entries,
    MaskLayer(usize),
    MaskModifier(usize),
    TheGroupItself,
}

#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    dabs: Arc<[[f32; DAB_LEN]]>,
}

#[cfg(test)]
impl LayerRaster {
    pub(crate) fn without_dabs(img: Img) -> Self {
        Self {
            img,
            dabs: Arc::new([]),
        }
    }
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

fn groups_around(entries: &[StackEntry], tool: InstanceId) -> Vec<&MaskStack> {
    walk_entries(entries, |node, slot| match node.id() == tool {
        true => ControlFlow::Break(
            (slot.levels())
                .filter_map(|level| match level.entry() {
                    StackEntry::Masked(group) => Some(group),
                    StackEntry::Tool(_) => None,
                })
                .collect(),
        ),
        false => ControlFlow::Continue(()),
    })
    .unwrap_or_default()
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
            _ => self.run_graph(inst, input, None, PlannedAt::LayoutScale, input_key)?,
        };
        if let (Some(k), Some(input_key)) = (key, input_key) {
            (self.eng.caches).forget_the_mask_replaced_by_the_drag(
                inst.id(),
                input_key.digest(),
                &k,
            );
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
        let dabs: &[[f32; DAB_LEN]] = bytemuck::cast_slice(data);

        let defs = [(def, inst)];
        let unit = self
            .eng
            .unit(ShaderUnitKey::Dabs(ToolVersion::of(def)), || dab_unit(def))?;
        let looks_under_a_dab = match image_under.is_some() && unit.looks_under_its_dabs {
            true => {
                let key = ShaderUnitKey::ImageUnderDabs(ToolVersion::of(def));
                Some(self.eng.unit(key, || image_under_dabs_unit(def))?)
            }
            false => None,
        };
        let read_by_the_dabs = |key: &str| {
            crate::wgsl::param_bytes(&def.params, key).is_none_or(|bytes| {
                (std::iter::once(&unit).chain(&looks_under_a_dab))
                    .any(|unit| unit.reads.overlaps_params(&bytes))
            })
        };
        let others: Vec<_> = (inst.params().iter())
            .filter(|(key, value)| {
                let is_a_blob = matches!(value, crate::params::ParamValue::Blob(_));
                *key != param && (is_a_blob || read_by_the_dabs(key))
            })
            .collect();
        let mut blob_contents = Vec::new();
        for value in inst.params().values() {
            value.for_each_blob_ref(&mut |blob| {
                blob_contents.push(self.rec().blobs().content_of(blob));
            });
        }
        let raster_inputs = (
            (
                inst.id(),
                inst.tool(),
                def.version,
                inst.opacity(),
                inst.blend(),
            ),
            others,
            blob_contents,
            (input.frame.pt, self.pass.scale.bits(), region),
            self.pass.shared_content_tools_may_read,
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
        let dabs: Arc<[[f32; DAB_LEN]]> = dabs.into();
        let acc = self.zeroed_texture(region.size(), wgpu::TextureFormat::R32Float, "dabs");
        let mut done = 0;
        if let Some(c) = cached {
            self.work.copy(&c.img, &acc, [0, 0]);
            done = c.dabs.len();
        }
        let image_under_each_dab = looks_under_a_dab.map(|looks_under_a_dab| {
            let found = self.texture(
                Size::new(DAB_CHUNK as u32, 1),
                crate::wgsl::WORKING,
                "image under dabs",
            );
            (looks_under_a_dab, found)
        });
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

    pub(super) fn live_part_of(&self, ms: &MaskStack) -> Option<LivePart> {
        let live = self.pass.switches.live?;
        let is_live = |tool: &Instance| tool.id() == live;
        if ms.id == live {
            return Some(LivePart::TheGroupItself);
        }
        if let Some(at) = ms.mask.layers.iter().position(|l| is_live(&l.source)) {
            return Some(LivePart::MaskLayer(at));
        }
        if let Some(at) = ms.mask.modifiers.iter().position(is_live) {
            return Some(LivePart::MaskModifier(at));
        }
        index_holding(ms.entries(), live).map(|_| LivePart::Entries)
    }

    pub(super) fn frame_bytes_the_drag_reads_beside_pass_outputs(
        &self,
        dragged: &Instance,
        input: &FramePixels,
    ) -> Result<u64> {
        let frame = img_bytes(&input.img);
        let mask = input.img.size.w as u64 * input.img.size.h as u64 * size_of::<f32>() as u64;
        let the_input_of_the_group_or_tool = frame;
        let mut bytes = the_input_of_the_group_or_tool;
        for ms in groups_around(self.rec().stack(), dragged.id()) {
            let matte_at = match self.decontaminates(ms)? {
                true => self.matte_layer(&ms.mask)?,
                false => None,
            };
            let plate = matte_at.map_or(0, |_| frame);
            let plate_estimates = 2 * frame;
            let result_of_the_inner_tools = frame;
            bytes += match self.live_part_of(ms) {
                Some(LivePart::MaskLayer(at)) if matte_at == Some(at) => 0,
                Some(LivePart::MaskLayer(_)) if matte_at.is_some() => plate_estimates,
                Some(LivePart::MaskLayer(_)) => result_of_the_inner_tools,
                Some(LivePart::MaskModifier(_) | LivePart::Entries) => {
                    mask + plate + result_of_the_inner_tools
                }
                Some(LivePart::TheGroupItself) | None => 0,
            };
        }
        Ok(bytes)
    }

    pub(super) fn layers_key(&self, mask: &Mask) -> u64 {
        let layers = (mask.layers.iter())
            .map(|l| {
                (
                    self.res.instance_key(&l.source),
                    l.combine,
                    l.density,
                    l.invert,
                )
            })
            .collect::<Vec<_>>();
        ("the combined layers", layers).content_hash()
    }

    fn keys_before_each_modifier_and_after_all(
        &self,
        mask: &Mask,
        input_key: &Key<FrameKey>,
    ) -> Vec<Key<FrameKey>> {
        let combined = input_key.then(self.layers_key(mask));
        std::iter::once(combined.clone())
            .chain(mask.modifiers.iter().scan(combined, |before, m| {
                *before = before.then(self.res.instance_key(m));
                Some(before.clone())
            }))
            .collect()
    }

    pub(super) fn keep_image(&self, key: Key<FrameKey>, img: &Img, under: &FramePixels) {
        let kept = FramePixels {
            img: img.clone(),
            ..under.clone()
        };
        self.cache_put(key, &kept);
    }

    pub(super) fn kept_image(&self, key: &Key<FrameKey>) -> Option<Img> {
        Some(self.kept_frame(key)?.img)
    }

    fn eval_mask(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<EvaluatedMask> {
        const MODIFIED_MASK: &str = "the modified mask";
        const KEPT_PLATE: &str = "the kept plate";
        let modifiers = &ms.mask.modifiers;
        let step_keys =
            input_key.map(|k| self.keys_before_each_modifier_and_after_all(&ms.mask, k));
        let kept_key = |step: usize| {
            let keys = step_keys.as_ref()?;
            Some(keys[step].then(MODIFIED_MASK))
        };
        let decontaminates = self.decontaminates(ms)?;
        let plate_key = input_key
            .filter(|_| decontaminates)
            .map(|k| k.then((KEPT_PLATE, self.plate_key(&ms.mask))));
        let mut plate = plate_key.as_ref().and_then(|k| self.kept_image(k));
        let kept_step = match decontaminates && plate.is_none() {
            true => None,
            false => (0..=modifiers.len())
                .rev()
                .find_map(|step| Some((step, self.kept_image(&kept_key(step)?)?))),
        };
        let live = self.live_part_of(ms);
        let the_next_frame_reads_the_plate = match live {
            Some(LivePart::MaskLayer(_)) => false,
            Some(_) => true,
            None => self.pass.switches.live.is_none(),
        };
        let step_to_keep = match live {
            Some(LivePart::MaskModifier(at)) => Some(at),
            Some(LivePart::Entries | LivePart::TheGroupItself) => Some(modifiers.len()),
            Some(LivePart::MaskLayer(_)) | None => None,
        }
        .filter(|step| kept_step.as_ref().is_none_or(|(kept, _)| kept < step));
        let (first_step, mut acc) = match kept_step {
            Some(kept) => kept,
            None => {
                let (combined, split) = self.combined_layers(ms, input, input_key)?;
                if let Some(split) = split {
                    let made = self.plate(ms, input, &split, input_key)?;
                    if let Some(k) = plate_key
                        && the_next_frame_reads_the_plate
                    {
                        self.keep_image(k, &made, input);
                    }
                    plate = Some(made);
                }
                (0, combined)
            }
        };
        let res = self.res;
        for step in first_step..=modifiers.len() {
            if step_to_keep == Some(step)
                && let Some(k) = kept_key(step)
            {
                self.keep_image(k, &acc, input);
            }
            if let Some(m) = modifiers.get(step).filter(|m| !res.noop(m)) {
                let mask = MaskInput {
                    img: &acc,
                    key: step_keys.as_ref().map(|keys| &keys[step]),
                };
                acc = self.run_graph(m, input, Some(mask), PlannedAt::LayoutScale, input_key)?;
            }
        }
        Ok(EvaluatedMask { mask: acc, plate })
    }

    fn combined_layers(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<(Img, Option<MatteSplit>)> {
        let mask = &ms.mask;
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
        let combined = match acc {
            Some(a) => a,
            None => {
                self.zeroed_texture(input.img.size, wgpu::TextureFormat::R32Float, "empty mask")
            }
        };
        Ok((combined, matte_split))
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
        &self,
        ms: &MaskStack,
        evaluated: Option<&EvaluatedMask>,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> (FramePixels, Option<Key<FrameKey>>) {
        match evaluated.and_then(|e| e.plate.as_ref()) {
            Some(plate) => (
                FramePixels {
                    img: plate.clone(),
                    ..input.clone()
                },
                input_key.map(|k| k.then(self.plate_key(&ms.mask))),
            ),
            None => (input.clone(), input_key.cloned()),
        }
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
        evaluated: Option<&EvaluatedMask>,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        let covering = match evaluated {
            Some(evaluated) if self.entries_read_coverage(ms.entries())? => Some(&evaluated.mask),
            _ => None,
        };
        let entries_run_on_a_plate = evaluated.is_some_and(|e| e.plate.is_some());
        let the_same_result_serves_the_next_frame = match self.live_part_of(ms) {
            Some(LivePart::TheGroupItself) => true,
            Some(LivePart::MaskModifier(_)) => covering.is_none(),
            Some(LivePart::MaskLayer(_)) => covering.is_none() && !entries_run_on_a_plate,
            Some(LivePart::Entries) | None => false,
        };
        let keep = match the_same_result_serves_the_next_frame {
            true => KeptResults::TheLastOne,
            false => KeptResults::TheOneBeforeTheLiveTool,
        };
        let Some(covering) = covering else {
            return self.stack(ms.entries(), input.clone(), input_key, keep);
        };
        let around = self.pass.coverage.clone();
        let covered = self.coverage_within(around.as_ref(), covering, ms.mask.invert, input)?;
        let key_under_the_mask = input_key.map(|k| k.then(self.mask_key(&ms.mask)));
        self.pass.coverage = Some(covered);
        let flow = self.stack(
            ms.entries(),
            input.clone(),
            key_under_the_mask.as_ref(),
            keep,
        );
        self.pass.coverage = around;
        flow
    }

    fn mask_key(&self, mask: &Mask) -> u64 {
        let modifiers = (mask.modifiers.iter())
            .map(|m| self.res.instance_key(m))
            .collect::<Vec<_>>();
        (
            "the finished mask",
            self.layers_key(mask),
            modifiers,
            mask.invert,
        )
            .content_hash()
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
                true => Some(self.eval_mask(ms, input, input_key)?),
                false => None,
            };
            let (under, under_key) =
                self.stack_input_under(ms, evaluated.as_ref(), input, input_key);
            return self.masked_entries(ms, evaluated.as_ref(), &under, under_key.as_ref());
        }
        let asked = stop.and_then(Stop::mask) == Some(ms.id);
        if self.res.entries_noop(ms.entries()) && !asked {
            return Ok(Flow::Done(input.clone()));
        }
        if ms.changes_the_whole_frame_fully() && !asked {
            return Ok(match self.masked_entries(ms, None, input, input_key)? {
                Flow::Done(f) if stop == Some(Stop::After(ms.id)) => Flow::Stopped(f),
                flow => flow,
            });
        }
        let evaluated = self.eval_mask(ms, input, input_key)?;
        if asked {
            return Ok(Flow::Stopped(FramePixels {
                img: evaluated.mask,
                ..input.clone()
            }));
        }
        let (under, under_key) = self.stack_input_under(ms, Some(&evaluated), input, input_key);
        let mask = &evaluated.mask;
        let inner = match self.masked_entries(ms, Some(&evaluated), &under, under_key.as_ref())? {
            Flow::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "ministack");
        let site = self.site_of(input, self.pass.scale);
        match evaluated.plate {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Blobs, Mask, MaskLayer, Place, StackEntry};
    use crate::params::{BlobRef, ParamValue, Stroke, StrokePoint};
    use crate::render::{Coverage, NEVER_STALE, Render};
    use crate::tool::{Blob, BlobData, ToolDef};
    use crate::{Combine, Pt, RenderRequest, RenderScale};

    const BRUSH_SHAPED_BY_AN_IMAGE: &str = r#"
id = "user.stamp"
version = 1
name = "Stamp"
icon = "icon.svg"
output = "mask"

[[params]]
key = "strokes"
label = "Strokes"
kind = "strokes"

[[params]]
key = "stamp"
label = "Stamp"
kind = "blob"

[kind]
type = "brush"
wgsl = "shader.wgsl"
strokes = "strokes"
"#;

    fn brush_shaped_by_an_image() -> ToolDef {
        let manifest = crate::package::in_this_package_format(BRUSH_SHAPED_BY_AN_IMAGE);
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.clone().into_bytes()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "shader.wgsl" => Some(
                b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
                    return max(core_dab_base(), blob_stamp_sample(ctx.pos, ctx.frame).r);
                }"
                .to_vec(),
            ),
            _ => None,
        })
        .expect("a brush shaped by an image")
    }

    #[test]
    fn a_brush_paints_with_what_its_image_holds_now_and_not_with_what_the_name_held_before() {
        let def = brush_shaped_by_an_image();
        let mut registry = crate::Registry::new(crate::DeviceLimits::DESKTOP);
        registry.add_tool(def.clone()).expect("the brush registers");
        let eng = crate::engine::KeyedEngine::new(crate::testing::gpu(), registry).engine;
        let size = Size::new(32, 32);
        let source = crate::testing::flat_source("stamped", size, [0.5; 3]);
        let mut photo = crate::testing::add_photo(&eng, source);

        let stamp = BlobRef("named-by-hand".into());
        let across_the_photo = Stroke {
            points: [0.1, 0.9]
                .map(|x| StrokePoint {
                    at: Pt::new(x, 0.5),
                    pressure: 1.0,
                })
                .to_vec(),
            radius: 0.5,
            hardness: 1.0,
            flow: 1.0,
            erase: false,
        };
        let painted_group = photo.rec.edit(eng.registry(), |rec| {
            let mut brush = rec.instance(&def);
            let mut params = brush.params_checked_on_drop(eng.registry());
            params.set("strokes", vec![across_the_photo]);
            params.set("stamp", ParamValue::Blob(Some(stamp.clone())));
            drop(params);
            let layer = MaskLayer {
                source: brush,
                combine: Combine::Add,
                density: 1.0,
                invert: false,
            };
            let mask = Mask {
                layers: vec![layer],
                modifiers: Vec::new(),
                invert: false,
            };
            let group = rec.mask_stack("painted", mask);
            let id = group.id();
            rec.push(Place::Stack, StackEntry::Masked(group));
            id
        });
        let mut coverage_with_a_stamp_of = |value: f32| {
            let blob = Blob {
                width: 1,
                height: 1,
                channels: 1,
                data: BlobData::F32(vec![value]),
            };
            photo.rec.edit(eng.registry(), |rec| {
                rec.merge_blobs(&Blobs::from_saved([(stamp.clone(), blob)].into()));
            });
            let whole = RenderRequest::full(RenderScale::SOURCE);
            let preview = Render::preview(whole, NEVER_STALE);
            let ((_, coverage), _) = (eng.render(&photo.rec, &preview, Coverage(painted_group)))
                .expect("the mask renders");
            coverage[coverage.len() / 2]
        };
        assert_eq!(
            [0.25, 0.75].map(&mut coverage_with_a_stamp_of),
            [0.25, 0.75]
        );
    }
}
