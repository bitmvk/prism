use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) struct Input<'i> {
    pub(super) img: &'i Img,
    pub(super) origin: [i32; 2],
}

impl<'i> Input<'i> {
    fn of(frame_px: &'i FramePixels) -> Self {
        Self {
            img: &frame_px.img,
            origin: frame_px.origin,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct MaskInput<'m> {
    pub(super) img: &'m Img,
    pub(super) key: Option<&'m Key<FrameKey>>,
}

pub(super) struct Binds<'b> {
    pub(super) staged_params: Option<&'b [u8]>,
    pub(super) image_under_dabs: Option<&'b Img>,
    pub(super) g1: &'b [Res<'b>],
    pub(super) g2: &'b [Res<'b>],
}

#[derive(Clone, Copy)]
struct RawNoise {
    shot_gain: [f32; 4],
    read_variance: [f32; 4],
}

impl RawNoise {
    const HIDDEN_FROM_THE_STACK: RawNoise = RawNoise {
        shot_gain: [0.0; 4],
        read_variance: [0.0; 4],
    };
}

fn per_cfa_color([r, g, b]: [f32; 3]) -> [f32; 4] {
    const NO_FOURTH_CFA_COLOR: f32 = 0.0;
    [r, g, b, NO_FOURTH_CFA_COLOR]
}

#[derive(Clone, Copy)]
pub(super) struct InsideTheResample<'r> {
    pub(super) resample_params: &'r [u8],
    pub(super) resampled: &'r Img,
}

const PASS_OUTPUT: &str = "pass output";
const PASS_ZEROS: &str = "zeros of a pass that does not run";

fn pass_output_size(input: Size, pass: &crate::tool::Pass) -> Size {
    let f = |v: u32| ((v as f32 * pass.writes.scale).ceil() as u32).max(1);
    Size::new(f(input.w), f(input.h))
}

fn steady_passes(
    changing: &[bool],
    output_keys: &[Option<Key<FrameKey>>],
    feeders: &[Vec<usize>],
) -> Vec<bool> {
    let mut steady: Vec<bool> = Vec::with_capacity(changing.len());
    for (i, feeders) in feeders.iter().enumerate() {
        let its_inputs_are_steady = feeders.iter().all(|&from| steady[from]);
        steady.push(!changing[i] && output_keys[i].is_some() && its_inputs_are_steady);
    }
    steady
}

#[derive(Clone, Copy)]
struct PassToKeep {
    texels: u64,
    bytes: u64,
}

fn outputs_worth_keeping(
    passes: &[PassToKeep],
    read_by_what_changes: BTreeSet<usize>,
    steady: &[usize],
    budget: u64,
    runs_with: impl Fn(&BTreeSet<usize>) -> Vec<bool>,
) -> BTreeSet<usize> {
    let bytes_of = |kept: &BTreeSet<usize>| kept.iter().map(|&i| passes[i].bytes).sum::<u64>();
    if bytes_of(&read_by_what_changes) <= budget {
        return read_by_what_changes;
    }
    let texels_left_with = |kept: &BTreeSet<usize>| {
        let runs = runs_with(kept);
        (passes.iter().zip(runs))
            .filter(|(_, runs)| *runs)
            .map(|(pass, _)| pass.texels)
            .sum::<u64>()
    };
    let mut kept = BTreeSet::new();
    let mut texels_left = texels_left_with(&kept);
    loop {
        let room = budget - bytes_of(&kept);
        let best = (steady.iter())
            .filter(|&&i| !kept.contains(&i) && passes[i].bytes <= room)
            .map(|&i| {
                let mut with_it = kept.clone();
                with_it.insert(i);
                let saved = texels_left - texels_left_with(&with_it);
                (saved as f64 / passes[i].bytes as f64, with_it)
            })
            .max_by(|(a, ..), (b, ..)| a.total_cmp(b));
        match best {
            Some((saved_per_byte, with_the_best)) if saved_per_byte > 0.0 => {
                texels_left = texels_left_with(&with_the_best);
                kept = with_the_best.clone();
                for i in with_the_best {
                    kept.remove(&i);
                    let is_still_read = texels_left_with(&kept) != texels_left;
                    if is_still_read {
                        kept.insert(i);
                    }
                }
            }
            _ => return kept,
        }
    }
}

struct KeptPassOutputs {
    keys: HashMap<usize, Key<FrameKey>>,
    hits: HashMap<usize, Img>,
    runs: Vec<bool>,
}

impl KeptPassOutputs {
    fn none(graph: &crate::tool::FilterGraph) -> Self {
        Self {
            keys: HashMap::new(),
            hits: HashMap::new(),
            runs: vec![true; graph.passes.len()],
        }
    }

    fn passes_to_run(
        graph: &crate::tool::FilterGraph,
        kept: impl Fn(usize) -> bool,
        planned: &PlannedPasses,
    ) -> Vec<bool> {
        let needed = |kept: &dyn Fn(usize) -> bool, runs_anyway: &dyn Fn(usize) -> bool| {
            let mut wanted: std::collections::HashSet<&str> =
                std::iter::once(graph.output.as_str()).collect();
            let mut needed = vec![false; graph.passes.len()];
            for (i, pass) in graph.passes.iter().enumerate().rev() {
                let read_later = wanted.remove(pass.writes.name.as_str());
                if !(read_later || runs_anyway(i)) || kept(i) {
                    continue;
                }
                needed[i] = true;
                let reads = match planned.runs(i) {
                    true => pass.reads.iter().collect::<Vec<_>>(),
                    false => pass.fallback.iter().collect(),
                };
                wanted.extend(reads.into_iter().filter_map(|r| match r {
                    TexRef::Intermediate(n) => Some(n.as_str()),
                    _ => None,
                }));
            }
            needed
        };
        let feeds_the_output = needed(&|_| false, &|_| false);
        needed(&kept, &|i| !feeds_the_output[i])
    }
}

#[derive(Clone, Copy)]
pub(super) struct Site {
    pub(super) frame: FrameExtent,
    pub(super) scale: ReadScale,
    pub(super) region: Region,
    pub(super) probe: Option<InstanceId>,
}

const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
const LARGEST_FOCAL_PER_SENSOR_DIAGONAL: f32 = 1000.0;

fn focal_per_sensor_diagonal(src: &SourceImage) -> f32 {
    src.lens
        .as_ref()
        .and_then(|l| {
            let (f, crop) = (l.focal_length?, l.crop_factor?);
            let sensor_diagonal_mm = FULL_FRAME_DIAGONAL_MM / crop;
            (f > 0.0 && crop > 0.0).then_some(f / sensor_diagonal_mm)
        })
        .unwrap_or(0.0)
        .clamp(0.0, LARGEST_FOCAL_PER_SENSOR_DIAGONAL)
}

pub(super) fn globals_of_the_photo(src: &SourceImage, working: &WorkingSpace) -> CoreGlobals {
    let m = WorkingMatrices::of(working);
    let (cfa_size, cfa) = match &src.pixels {
        SourcePixels::Mosaic(m) => (
            [m.cfa.width, m.cfa.height],
            CoreGlobals::cfa_colors(&m.cfa.colors),
        ),
        _ => ([0, 0], CoreGlobals::cfa_colors(&[])),
    };
    let as_shot = src.as_shot.unwrap_or(Cct::NEUTRAL);
    let developing =
        CameraCalibration::of_source(src.camera.as_ref()).developing_into(working, as_shot);
    CoreGlobals {
        to_xyz: m.to_xyz,
        from_xyz: m.from_xyz,
        to_oklab_lms: m.oklab_lms.from_rgb,
        from_oklab_lms: m.oklab_lms.to_rgb,
        to_srgb_linear: m.to_srgb_linear,
        from_srgb_linear: m.from_srgb_linear,
        frame: [0.0; 2],
        scale: 0.0,
        long_edge: src.size.long_edge() as f32,
        origin: [0; 2],
        input_origin: [0; 2],
        render_size: [0; 2],
        region_size: [0; 2],
        cfa_size,
        source_scale: 0.0,
        probe_len: 0,
        cfa,
        probe: [0.0; 4],
        lens_focal: focal_per_sensor_diagonal(src),
        as_shot: [as_shot.kelvin as f32, as_shot.tint as f32],
        calibration_mired: developing.mired,
        xyz_to_camera: UniformArray(developing.xyz_to_camera),
        balanced_camera_to_working: UniformArray(developing.balanced_camera_to_working),
        as_shot_working_to_camera: developing.as_shot_working_to_camera,
        raw_noise_shot_gain: RawNoise::HIDDEN_FROM_THE_STACK.shot_gain,
        raw_noise_read_variance: RawNoise::HIDDEN_FROM_THE_STACK.read_variance,
    }
}

impl<'a> Exec<'a> {
    fn raw_noise_of_the_mosaic_read_by(&self, tools: &[&Instance]) -> RawNoise {
        let reads_the_mosaic = tools.iter().any(|t| {
            self.res
                .tool(t)
                .is_ok_and(|def| def.input == crate::tool::InputKind::Mosaic)
        });
        match &self.pass.src.pixels {
            SourcePixels::Mosaic(m) if reads_the_mosaic => RawNoise {
                shot_gain: per_cfa_color(m.noise.shot_gain),
                read_variance: per_cfa_color(m.noise.read_variance),
            },
            _ => RawNoise::HIDDEN_FROM_THE_STACK,
        }
    }

    fn globals(
        &self,
        site: Site,
        input_origin: [i32; 2],
        grid: Size,
        raw_noise: RawNoise,
    ) -> CoreGlobals {
        let rs = site.region.size();
        let probe = site.probe.and_then(|id| self.pass.plan.probes.get(&id));
        let (stat, len) = probe.map_or(([0.0; 4], 0), |p| (p.value.stat, p.value.data.len()));
        CoreGlobals {
            frame: site.frame.pt,
            scale: site.scale.get(),
            origin: site.region.origin(),
            input_origin,
            render_size: [grid.w, grid.h],
            region_size: [rs.w, rs.h],
            source_scale: site
                .scale
                .per_full_res_source_px(self.pass.src.bin_factor()),
            probe_len: len as u32,
            probe: stat,
            raw_noise_shot_gain: raw_noise.shot_gain,
            raw_noise_read_variance: raw_noise.read_variance,
            ..self.pass.globals_of_the_photo
        }
    }

    pub(super) fn dispatch(
        &mut self,
        unit: &EngineUnit,
        tools: &[&Instance],
        input: Input,
        site: Site,
        binds: Binds,
        grid: Size,
    ) {
        let c = unit.pipeline(&self.eng.pipelines, self.gpu());
        let raw_noise = self.raw_noise_of_the_mosaic_read_by(tools);
        let mut zeroed = [0u8; CORE_GLOBALS_BYTES_AT_MOST];
        let globals = self
            .globals(site, input.origin, grid, raw_noise)
            .bytes_into(&mut zeroed);
        let params_len = binds.staged_params.map_or(0, <[u8]>::len);
        self.work.reserve(&[params_len, globals.len()]);
        let staged = binds.staged_params.map(|p| self.work.stage(p));
        let (ring, globals_at) = self.work.stage(globals);
        let probe_data = site
            .probe
            .and_then(|id| self.pass.plan.probes.get(&id))
            .and_then(|p| p.texture(self.eng.gpu()))
            .unwrap_or(&self.eng.constants.no_probe_data);
        let image_under_dabs = binds
            .image_under_dabs
            .unwrap_or(&self.eng.constants.no_image_under_dabs);
        let g0 = [
            Res::Ring(&ring, globals_at),
            Res::Tex(input.img),
            Res::Tex(&self.pass.core.atlas),
            Res::Luts(&self.pass.core.luts),
            Res::Buffer(&self.pass.core.data),
            Res::Tex(probe_data),
            Res::Tex(image_under_dabs),
        ];
        let g1: Vec<Res> = (staged.iter().map(|(buffer, at)| Res::Ring(buffer, *at)))
            .chain(binds.g1.iter().copied())
            .collect();
        let workgroups = [
            grid.w.div_ceil(c.workgroup[0]),
            grid.h.div_ceil(c.workgroup[1]),
        ];
        self.work.compute(
            &c,
            [&g0, &g1, binds.g2],
            workgroups,
            tools.iter().map(|i| i.id()),
        );
        self.pass.stats.dispatches += 1;
    }

    pub(super) fn tool_binds(
        &self,
        defs: &[(&Tool, &Instance)],
    ) -> (Vec<(wgpu::Buffer, BufferRange)>, Vec<Img>) {
        use crate::wgsl::ToolTexture;
        let mut bufs = Vec::new();
        let mut textures = Vec::new();
        for (def, inst) in defs {
            bufs.push(self.pass.plan.uniforms.bound(self.gpu(), inst));
            for t in crate::wgsl::tool_textures(&def.params) {
                textures.push(match t {
                    ToolTexture::Blob(key) => {
                        let r = inst
                            .params()
                            .at_as::<Option<BlobRef>>(&ParamPath::key(&key))
                            .flatten();
                        self.eng.blob_view(self.rec(), r.as_ref(), &self.ctx.hold)
                    }
                    ToolTexture::ValueOfEachCode => self.eng.constants.value_of_each_code.clone(),
                });
            }
        }
        (bufs, textures)
    }

    pub(super) fn g1<'b>(
        defs: &[(&Tool, &Instance)],
        bufs: &'b [(wgpu::Buffer, BufferRange)],
        textures: &'b [Img],
    ) -> Vec<Res<'b>> {
        let mut out = Vec::new();
        let mut textures = textures.iter();
        for (i, (def, _)) in defs.iter().enumerate() {
            let (buffer, range) = &bufs[i];
            out.push(Res::BufferAt(buffer, *range));
            for _ in crate::wgsl::tool_textures(&def.params) {
                out.push(Res::Tex(
                    textures
                        .next()
                        .expect("tool_binds made one texture per tool texture"),
                ));
            }
        }
        out
    }

    pub(super) fn site_of(&self, f: &FramePixels, scale: ReadScale) -> Site {
        Site {
            frame: f.frame,
            scale,
            region: f.region(),
            probe: None,
        }
    }

    pub(super) fn run_pixel(
        &mut self,
        tools: &[&Instance],
        input: &FramePixels,
        mosaic: bool,
        mask_out: bool,
        scale: ReadScale,
    ) -> Result<Img> {
        let defs: Vec<(&Tool, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.res.tool(i)?, *i)))
            .collect::<Result<Vec<_>>>()?;
        let fmt = if mosaic || mask_out {
            wgpu::TextureFormat::R32Float
        } else {
            crate::wgsl::WORKING
        };
        let key = ShaderUnitKey::Pixel {
            format: fmt,
            mask_out,
            tools: ToolVersion::all(&defs),
        };
        let unit = self.eng.unit(key, || {
            pixel_unit(
                &defs.iter().map(|(d, _)| *d).collect::<Vec<_>>(),
                fmt,
                mask_out,
            )
        })?;
        let out = self.texture(input.img.size, fmt, "pixel");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let mut site = self.site_of(input, scale);
        if mosaic && let [only_tool] = tools {
            site.probe = Some(only_tool.id());
        }
        self.dispatch(
            &unit,
            tools,
            Input::of(input),
            site,
            Binds {
                staged_params: None,
                image_under_dabs: None,
                g1: &g1,
                g2: &[Res::Tex(&out)],
            },
            out.size,
        );
        if !mask_out && !mosaic {
            self.pass.stats.pixel_units += 1;
        }
        Ok(out)
    }

    pub(super) fn run_geometry(
        &mut self,
        tools: &[&Instance],
        input: &FramePixels,
        out_frame: FrameExtent,
        out_region: Region,
    ) -> Result<FramePixels> {
        let defs: Vec<(&Tool, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.res.tool(i)?, *i)))
            .collect::<Result<Vec<_>>>()?;
        let unit = self
            .eng
            .unit(ShaderUnitKey::Geometry(ToolVersion::all(&defs)), || {
                geometry_unit(&defs.iter().map(|(d, _)| *d).collect::<Vec<_>>())
            })?;
        let size = out_region.size();
        let out = self.texture(size, crate::wgsl::WORKING, "geometry");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let site = Site {
            frame: out_frame,
            scale: self.pass.scale,
            region: out_region,
            probe: None,
        };
        self.dispatch(
            &unit,
            tools,
            Input::of(input),
            site,
            Binds {
                staged_params: None,
                image_under_dabs: None,
                g1: &g1,
                g2: &[Res::Tex(&out)],
            },
            size,
        );
        self.pass.stats.resamples += 1;
        Ok(FramePixels {
            img: out,
            frame: out_frame,
            origin: out_region.origin(),
        })
    }

    pub(super) fn run_graph(
        &mut self,
        inst: &Instance,
        input: &FramePixels,
        mask: Option<MaskInput>,
        at: PlannedAt,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        self.run_graph_with_its_last_pass(inst, input, mask, at, input_key, None)
    }

    pub(super) fn demosaics_last_pass_can_run_inside_the_resample(
        &self,
        inst: &Instance,
    ) -> Result<bool> {
        let def = self.res.tool(inst)?;
        let Some((graph, last)) = (def.kind.graph()).and_then(|g| Some((g, g.passes.last()?)))
        else {
            return Ok(false);
        };
        Ok(last.writes.name == graph.output
            && self
                .planned_passes(inst, PlannedAt::SourceScale)
                .runs(graph.passes.len() - 1)
            && !self.keeps_pass_outputs_of(inst)
            && writes_what_a_resample_reads(last)
            && self.pass_unit_of(def, graph, last)?.run_can_repeat)
    }

    pub(super) fn run_graph_with_its_last_pass(
        &mut self,
        inst: &Instance,
        input: &FramePixels,
        mask: Option<MaskInput>,
        at: PlannedAt,
        input_key: Option<&Key<FrameKey>>,
        last_pass: Option<InsideTheResample>,
    ) -> Result<Img> {
        let def = self.res.tool(inst)?;
        let graph = def
            .kind
            .graph()
            .expect("validation admits only filter-graph tools where a graph runs");
        let defs = vec![(def, inst)];
        let (bufs, blobs) = self.tool_binds(&defs);
        let mut inter: HashMap<String, Img> = HashMap::new();
        let coverage = match &self.pass.coverage {
            Some(of_the_masks_around) => {
                assert_eq!(
                    of_the_masks_around.size, input.img.size,
                    "a coverage has one value for every pixel the tool reads"
                );
                of_the_masks_around.clone()
            }
            None => self.eng.constants.full_coverage.clone(),
        };
        let planned = self.planned_passes(inst, at).clone();
        let mut site = self.site_of(input, self.read_scale(at));
        site.probe = Some(inst.id());
        let kept = match input_key.filter(|_| self.keeps_pass_outputs_of(inst)) {
            Some(key) => self.kept_pass_outputs(graph, inst, input, mask, at, key)?,
            None => KeptPassOutputs::none(graph),
        };
        for (i, pass) in graph.passes.iter().enumerate() {
            inter.retain(|name, _| graph.still_needs(name, &graph.passes[i..]));
            if let Some(hit) = kept.hits.get(&i) {
                inter.insert(pass.writes.name.clone(), hit.clone());
                continue;
            }
            if !kept.runs[i] {
                continue;
            }
            if !planned.runs(i) {
                let stand_in = match pass.when_skipped() {
                    WhenSkipped::MakesNothing => continue,
                    WhenSkipped::LeavesZeros => {
                        (self.eng.constants.zeros_of_a_pass_that_does_not_run).clone()
                    }
                    WhenSkipped::Reads(TexRef::Input) => input.img.clone(),
                    WhenSkipped::Reads(TexRef::Mask) => {
                        mask.expect(MASK_ONLY_INSIDE_A_MASK).img.clone()
                    }
                    WhenSkipped::Reads(TexRef::Coverage) => {
                        unreachable!("validation refuses this fallback")
                    }
                    WhenSkipped::Reads(TexRef::Intermediate(n)) => {
                        inter.get(n).cloned().ok_or_else(|| EngineError::Tool {
                            tool: def.id.clone(),
                            failure: ToolFailure::FallbackSkipped {
                                pass: pass.name.clone(),
                                texture: n.clone(),
                            },
                        })?
                    }
                };
                inter.insert(pass.writes.name.clone(), stand_in);
                continue;
            }
            let is_last = i + 1 == graph.passes.len();
            let inside_the_resample = last_pass.filter(|_| is_last);
            let unit = match inside_the_resample {
                Some(_) => self.pass_inside_the_resample_unit_of(def, graph, pass)?,
                None => self.pass_unit_of(def, graph, pass)?,
            };
            let size = pass_output_size(input.img.size, pass);
            let format = crate::wgsl::assemble::tex_format(pass.writes.format);
            let out = match (inside_the_resample, pass.form.writes_every_texel()) {
                (Some(resample), _) => resample.resampled.clone(),
                (None, true) => self.texture(size, format, &pass.name),
                (None, false) => self.zeroed_texture(size, format, &pass.name),
            };
            #[cfg(feature = "test-util")]
            if let (crate::tool::PassForm::Raw(crate::tool::PassWrites::EveryTexel), Some(marker)) =
                (pass.form, self.eng.every_texel_output_marker())
            {
                self.work.fill_with(&out, marker);
            }
            {
                let mut g2: Vec<Res> = Vec::new();
                for r in &pass.reads {
                    match r {
                        TexRef::Input => {}
                        TexRef::Mask => {
                            g2.push(Res::Tex(mask.expect(MASK_ONLY_INSIDE_A_MASK).img));
                        }
                        TexRef::Coverage => g2.push(Res::Tex(&coverage)),
                        TexRef::Intermediate(n) => {
                            let t = inter.get(n).ok_or_else(|| EngineError::Tool {
                                tool: def.id.clone(),
                                failure: ToolFailure::PassInputSkipped {
                                    pass: pass.name.clone(),
                                    texture: n.clone(),
                                },
                            })?;
                            g2.push(Res::Tex(t));
                        }
                    }
                }
                g2.push(Res::Tex(&out));
                let g1 = Self::g1(&defs, &bufs, &blobs);
                self.dispatch(
                    &unit,
                    &[inst],
                    Input::of(input),
                    site,
                    Binds {
                        staged_params: inside_the_resample.map(|r| r.resample_params),
                        image_under_dabs: None,
                        g1: &g1,
                        g2: &g2,
                    },
                    out.size,
                );
            }
            if let Some(key) = kept.keys.get(&i) {
                let bytes = img_bytes(&out);
                self.eng.caches.put(
                    key.clone(),
                    (out.clone(), input.frame.pt, input.origin),
                    bytes,
                    &self.ctx.hold,
                );
            }
            inter.insert(pass.writes.name.clone(), out);
        }
        inter
            .remove(&graph.output)
            .ok_or_else(|| EngineError::Tool {
                tool: def.id.clone(),
                failure: ToolFailure::NoOutput,
            })
    }

    fn pass_unit_of(
        &self,
        def: &Tool,
        graph: &crate::tool::FilterGraph,
        pass: &crate::tool::Pass,
    ) -> Result<Arc<EngineUnit>> {
        let key = ShaderUnitKey::Pass {
            tool: ToolVersion::of(def),
            pass: pass.name.clone(),
        };
        self.eng.unit(key, || pass_unit(def, graph, pass))
    }

    fn shared_content_read(&self, reads: &PassReads, def: &Tool, inst: &Instance) -> u64 {
        use crate::wgsl::ToolTexture;
        let shared = &self.pass.plan.uniforms.res;
        let blobs = self.rec().blobs();
        let blob_contents: Vec<_> = (crate::wgsl::tool_textures(&def.params).iter())
            .filter(|_| reads.tool_textures)
            .filter_map(|texture| match texture {
                ToolTexture::Blob(key) => Some(
                    (inst.params())
                        .at_as::<Option<BlobRef>>(&ParamPath::key(key))
                        .flatten()
                        .and_then(|r| blobs.content_of(&r)),
                ),
                ToolTexture::ValueOfEachCode => None,
            })
            .collect();
        (
            reads.atlas.then(|| shared.atlas_content()),
            reads.luts.then(|| shared.lut_content()),
            reads.data.then(|| shared.data_content()),
            blob_contents,
        )
            .content_hash()
    }

    fn pass_inside_the_resample_unit_of(
        &self,
        def: &Tool,
        graph: &crate::tool::FilterGraph,
        pass: &crate::tool::Pass,
    ) -> Result<Arc<EngineUnit>> {
        let key = ShaderUnitKey::PassInsideTheResample {
            tool: ToolVersion::of(def),
            pass: pass.name.clone(),
        };
        (self.eng).unit(key, || pass_inside_the_resample_unit(def, graph, pass))
    }

    fn keeps_pass_outputs_of(&self, inst: &Instance) -> bool {
        self.pass.switches.caching && self.pass.switches.live == Some(inst.id())
    }

    fn frames_budget_of_this_tile(&self) -> u64 {
        let of_this_tile = (self.pass.reqs.as_ref()).map_or(1, |reqs| reqs.reads().pixels.max(1));
        let of_all_tiles = self.pass.pixels_read_by_this_render.max(of_this_tile);
        let budget = self.eng.caches.frames_budget() as u128;
        (budget * of_this_tile as u128 / of_all_tiles as u128) as u64
    }

    fn kept_pass_outputs(
        &self,
        graph: &crate::tool::FilterGraph,
        inst: &Instance,
        input: &FramePixels,
        mask: Option<MaskInput>,
        at: PlannedAt,
        input_key: &Key<FrameKey>,
    ) -> Result<KeptPassOutputs> {
        let def = self.res.tool(inst)?;
        let planned = self.planned_passes(inst, at);
        let site = self.site_of(input, self.read_scale(at));
        let probe = self.pass.plan.probes.get(&inst.id()).map(|p| p.hash);
        let uniform = self.pass.plan.uniforms.of(inst);
        let mut origin_of: HashMap<&str, (Option<Key<FrameKey>>, Option<usize>)> = HashMap::new();
        let mut output_keys: Vec<Option<Key<FrameKey>>> = Vec::with_capacity(graph.passes.len());
        let mut feeders: Vec<Vec<usize>> = Vec::with_capacity(graph.passes.len());
        let mut reads_params: Vec<bool> = Vec::with_capacity(graph.passes.len());
        for (i, pass) in graph.passes.iter().enumerate() {
            let origin = |r: &TexRef| match r {
                TexRef::Input => (Some(input_key.clone()), None),
                TexRef::Intermediate(n) => {
                    origin_of.get(n.as_str()).cloned().unwrap_or((None, None))
                }
                TexRef::Mask => (mask.and_then(|mask| mask.key.cloned()), None),
                TexRef::Coverage => (Some(input_key.clone()), None),
            };
            if !planned.runs(i) {
                let stand_in = match pass.when_skipped() {
                    WhenSkipped::MakesNothing => None,
                    WhenSkipped::LeavesZeros => Some((Some(input_key.then(PASS_ZEROS)), None)),
                    WhenSkipped::Reads(fallback) => Some(origin(fallback)),
                };
                if let Some(stand_in) = stand_in {
                    origin_of.insert(&pass.writes.name, stand_in);
                }
                output_keys.push(None);
                feeders.push(Vec::new());
                reads_params.push(false);
                continue;
            }
            let unit = self.pass_unit_of(def, graph, pass)?;
            let origins: Vec<_> = pass.reads.iter().map(origin).collect();
            let read_keys: Option<Vec<u64>> = (origins.iter())
                .map(|(key, _)| Some(key.as_ref()?.digest()))
                .collect();
            let key = read_keys.map(|read_keys| {
                input_key.then((
                    PASS_OUTPUT,
                    unit.content_hash,
                    &pass.name,
                    read_keys,
                    (site.region, site.scale.bits(), site.frame.pt, probe),
                    unit.reads.params_read(uniform),
                    self.shared_content_read(&unit.reads, def, inst),
                ))
            });
            origin_of.insert(&pass.writes.name, (key.clone(), Some(i)));
            output_keys.push(key);
            feeders.push(origins.into_iter().filter_map(|(_, from)| from).collect());
            reads_params.push(unit.reads != PassReads::only_images_and_site());
        }
        let digests = (output_keys.iter())
            .map(|key| key.as_ref().map(Key::digest))
            .collect();
        let tile = (site.region, site.scale.bits());
        let changing = (self.eng.caches)
            .passes_changed_by_the_drag(inst.id(), tile, input_key.digest(), digests)
            .unwrap_or(reads_params);
        let steady = steady_passes(&changing, &output_keys, &feeders);
        let makes_the_output = origin_of
            .get(graph.output.as_str())
            .and_then(|(_, from)| *from);
        let read_by_what_changes: BTreeSet<usize> = (feeders.iter().enumerate())
            .filter(|(i, _)| !steady[*i])
            .flat_map(|(_, feeders)| feeders.iter().copied())
            .chain(makes_the_output)
            .filter(|&i| steady[i])
            .collect();
        let passes: Vec<PassToKeep> = (graph.passes.iter())
            .map(|pass| {
                let size = pass_output_size(input.img.size, pass);
                let format = crate::wgsl::assemble::tex_format(pass.writes.format);
                let bpp = format
                    .block_copy_size(None)
                    .expect("a pass writes a format with one aspect and a fixed texel size");
                let texels = size.w as u64 * size.h as u64;
                PassToKeep {
                    texels,
                    bytes: texels * bpp as u64,
                }
            })
            .collect();
        let budget = (self.frames_budget_of_this_tile())
            .saturating_sub(self.frame_bytes_the_drag_reads_beside_pass_outputs(inst, input)?);
        let steady_ones: Vec<usize> = (0..steady.len()).filter(|&i| steady[i]).collect();
        let runs_with = |kept: &BTreeSet<usize>| {
            KeptPassOutputs::passes_to_run(graph, |i| kept.contains(&i), planned)
        };
        let to_keep = outputs_worth_keeping(
            &passes,
            read_by_what_changes,
            &steady_ones,
            budget,
            runs_with,
        );
        let keys: HashMap<usize, Key<FrameKey>> = (output_keys.into_iter().enumerate())
            .filter(|(i, _)| to_keep.contains(i))
            .filter_map(|(i, key)| Some((i, key?)))
            .collect();
        let hits: HashMap<usize, Img> = (keys.iter())
            .filter_map(|(&i, k)| {
                let hit = self.eng.caches.get(k, &self.ctx.hold)?;
                Some((i, hit.0.clone()))
            })
            .collect();
        let runs = KeptPassOutputs::passes_to_run(graph, |i| hits.contains_key(&i), planned);
        Ok(KeptPassOutputs { keys, hits, runs })
    }

    pub(super) fn internal<P: InternalParams>(
        &mut self,
        params: P,
        input: &FramePixels,
        site: Site,
        outputs: &[Res],
        grid: Size,
    ) -> Result<()> {
        let shader = P::SHADER;
        let unit = self
            .eng
            .unit(ShaderUnitKey::Internal(shader), || Ok(shader.unit()))?;
        let bytes = params.bytes();
        self.dispatch(
            &unit,
            &[],
            Input::of(input),
            site,
            Binds {
                staged_params: Some(&bytes),
                image_under_dabs: None,
                g1: &[],
                g2: outputs,
            },
            grid,
        );
        Ok(())
    }

    pub(super) fn run_filter_tool(
        &mut self,
        inst: &Instance,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<FramePixels> {
        let result = self.run_graph(inst, input, None, PlannedAt::LayoutScale, input_key)?;
        if inst.opacity() == 1.0
            && inst.blend() == crate::edit::Blend::Normal
            && result.format() == crate::wgsl::WORKING
        {
            return Ok(FramePixels {
                img: result,
                ..input.clone()
            });
        }
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "blend");
        let site = self.site_of(input, self.pass.scale);
        self.internal(
            FilterBlendParams {
                opacity: inst.opacity(),
                blend: inst.blend().code(),
            },
            input,
            site,
            &[Res::Tex(&result), Res::Tex(&out)],
            out.size,
        )?;
        Ok(FramePixels {
            img: out,
            ..input.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_SIZE: PassToKeep = PassToKeep {
        texels: 100,
        bytes: 1600,
    };

    fn chain_whose_last_pass_reads_every_earlier_one(kept: &BTreeSet<usize>) -> Vec<bool> {
        const LAST: usize = 3;
        let mut runs = [false, false, false, true];
        for (i, runs) in runs.iter_mut().enumerate().take(LAST) {
            *runs = !kept.contains(&i);
        }
        runs.to_vec()
    }

    fn chain_whose_last_pass_reads_the_one_before(kept: &BTreeSet<usize>) -> Vec<bool> {
        let nearest = (0..3).rev().find(|i| kept.contains(i));
        (0..4)
            .map(|i| nearest.is_none_or(|kept| i > kept))
            .collect()
    }

    fn passes() -> [PassToKeep; 4] {
        [FULL_SIZE; 4]
    }

    #[test]
    fn every_output_read_by_what_changes_is_kept_when_they_all_fit() {
        let kept = outputs_worth_keeping(
            &passes(),
            [0, 1, 2].into(),
            &[0, 1, 2],
            3 * FULL_SIZE.bytes,
            chain_whose_last_pass_reads_every_earlier_one,
        );
        assert_eq!(kept, [0, 1, 2].into());
    }

    #[test]
    fn as_many_outputs_as_fit_are_kept_when_not_all_do() {
        let kept = outputs_worth_keeping(
            &passes(),
            [0, 1, 2].into(),
            &[0, 1, 2],
            2 * FULL_SIZE.bytes + 1,
            chain_whose_last_pass_reads_every_earlier_one,
        );
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn the_output_that_saves_the_most_work_per_byte_is_kept_first() {
        let mut passes = passes();
        passes[2].bytes = 2 * FULL_SIZE.bytes;
        let kept = outputs_worth_keeping(
            &passes,
            [2].into(),
            &[0, 1, 2],
            FULL_SIZE.bytes,
            chain_whose_last_pass_reads_the_one_before,
        );
        assert_eq!(
            kept,
            [1].into(),
            "the output that does not fit gives way to the one before it"
        );
    }

    #[test]
    fn an_output_made_needless_by_a_later_one_gives_its_room_back() {
        let mut passes = passes();
        passes[0].bytes = 10;
        passes[1].bytes = 1000;
        let kept = outputs_worth_keeping(
            &passes,
            [2].into(),
            &[0, 1, 2],
            1010,
            chain_whose_last_pass_reads_the_one_before,
        );
        assert_eq!(kept, [1].into());
    }

    #[test]
    fn nothing_is_kept_without_room() {
        let kept = outputs_worth_keeping(
            &passes(),
            [0, 1, 2].into(),
            &[0, 1, 2],
            0,
            chain_whose_last_pass_reads_every_earlier_one,
        );
        assert_eq!(kept, BTreeSet::new());
    }
}
