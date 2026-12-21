use super::*;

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
        unit: &ShaderUnit,
        tools: &[&Instance],
        input: Input,
        site: Site,
        binds: Binds,
        grid: Size,
    ) {
        let c = self.eng.pipelines.get(self.gpu(), unit);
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
        mask: Option<&Img>,
        scale: ReadScale,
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
        let mut site = self.site_of(input, scale);
        site.probe = Some(inst.id());
        for (i, pass) in graph.passes.iter().enumerate() {
            inter.retain(|name, _| graph.still_needs(name, &graph.passes[i..]));
            if !def.pass_enabled(pass, inst.params()) {
                if let Some(fb) = &pass.fallback {
                    let alias = match fb {
                        TexRef::Input => input.img.clone(),
                        TexRef::Mask => mask.expect(MASK_ONLY_INSIDE_A_MASK).clone(),
                        TexRef::Coverage => unreachable!("validation refuses this fallback"),
                        TexRef::Intermediate(n) => {
                            inter.get(n).cloned().ok_or_else(|| EngineError::Tool {
                                tool: def.id.clone(),
                                failure: ToolFailure::FallbackSkipped {
                                    pass: pass.name.clone(),
                                    texture: n.clone(),
                                },
                            })?
                        }
                    };
                    inter.insert(pass.writes.name.clone(), alias);
                }
                continue;
            }
            let key = ShaderUnitKey::Pass {
                tool: ToolVersion::of(def),
                pass: pass.name.clone(),
            };
            let unit = self.eng.unit(key, || pass_unit(def, graph, pass))?;
            let size = {
                let s = input.img.size;
                let f = |v: u32| ((v as f32 * pass.writes.scale).ceil() as u32).max(1);
                Size::new(f(s.w), f(s.h))
            };
            let format = crate::wgsl::assemble::tex_format(pass.writes.format);
            let out = match pass.form.writes_every_texel() {
                true => self.texture(size, format, &pass.name),
                false => self.zeroed_texture(size, format, &pass.name),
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
                        TexRef::Mask => g2.push(Res::Tex(mask.expect(MASK_ONLY_INSIDE_A_MASK))),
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
                        staged_params: None,
                        image_under_dabs: None,
                        g1: &g1,
                        g2: &g2,
                    },
                    size,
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
    ) -> Result<FramePixels> {
        let result = self.run_graph(inst, input, None, self.pass.scale)?;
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
