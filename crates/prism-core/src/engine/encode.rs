use super::*;
use crate::color::DynamicRange;

pub(crate) struct EncodeTarget<'t> {
    pub(crate) texture: &'t wgpu::Texture,
    pub(crate) view: &'t wgpu::TextureView,
    pub(crate) region: Region,
}

#[derive(Clone, Copy)]
pub(crate) struct Spaces<'s> {
    pub(crate) working: &'s WorkingSpace,
    pub(crate) light: LightReference,
    pub(crate) output: &'s OutputTarget,
}

pub(super) type Encoder = (wgpu::RenderPipeline, [wgpu::BindGroupLayout; 2]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Encoding {
    OutputSpace,
    MaskOverlay,
}

fn writes_codes(format: wgpu::TextureFormat) -> bool {
    format.sample_type(None, None) == Some(wgpu::TextureSampleType::Uint)
}

pub(crate) const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const HDR_DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub(crate) fn display_format_of(output: &OutputTarget) -> wgpu::TextureFormat {
    match (&output.space.transfer, output.dynamic_range()) {
        (TransferFn::Linear, DynamicRange::Hdr) => HDR_DISPLAY_FORMAT,
        _ => DISPLAY_FORMAT,
    }
}

pub(super) fn is_a_display_format(format: wgpu::TextureFormat) -> bool {
    [DISPLAY_FORMAT, HDR_DISPLAY_FORMAT].contains(&format)
}

pub fn display_texture(gpu: &GpuContext, size: Size) -> wgpu::Texture {
    display_texture_in(gpu, size, DISPLAY_FORMAT)
}

pub fn display_texture_in(
    gpu: &GpuContext,
    size: Size,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    assert!(
        is_a_display_format(format),
        "{format:?} is not a display format"
    );
    gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("display"),
        size: wgpu::Extent3d {
            width: size.w.max(1),
            height: size.h.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: super::display_mips::display_mip_levels(size),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: crate::gpu::srgb_view_of(format),
    })
    .handed_to_the_caller()
}

impl Engine {
    pub(crate) fn render_tiles_from(
        &self,
        ex: &mut Exec,
        out: Region,
        mut sink: impl FnMut(&mut Recording, &FramePixels, Region, &Hold) -> Result<()>,
    ) -> Result<RenderStats> {
        ex.each_tile(out, |ex, frame_px, rect| {
            ex.pass.stats.tiles += 1;
            let ctx = ex.ctx;
            sink(&mut ex.work, frame_px, rect, &ctx.hold)
        })?;
        self.gpu.end_frame_keeping_one_in_flight()?;
        Ok(ex.pass.stats)
    }

    pub(crate) fn encode_tile(
        &self,
        work: &mut Recording,
        spaces: Spaces,
        frame_px: &FramePixels,
        rect: Region,
        tile: &wgpu::Texture,
        hold: &Hold,
    ) {
        let view = super::display_mips::mip_zero_view(tile);
        let into = EncodeTarget {
            texture: tile,
            view: &view,
            region: rect,
        };
        self.encode(work, frame_px, rect, &into, spaces, hold);
    }

    pub(super) fn encoder(&self, encoding: Encoding, format: wgpu::TextureFormat) -> Arc<Encoder> {
        if let Some(e) = self.encoders.lock().get(&(encoding, format)) {
            return e.clone();
        }
        let (src, fragment) = match encoding {
            Encoding::OutputSpace => (
                crate::internal::encode_src(),
                if writes_codes(format) {
                    "fs_codes"
                } else {
                    "fs"
                },
            ),
            Encoding::MaskOverlay => {
                assert!(
                    !writes_codes(format),
                    "a mask overlay is drawn into a display texture, not {format:?}"
                );
                (crate::internal::mask_overlay_src(), "fs")
            }
        };
        let d = &self.gpu.device;
        let g0 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &crate::gpu::core_group0_layout_entries(),
        });
        let g1 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = crate::gpu::create_shader_module_from_wgsl(d, &src);
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&g0), Some(&g1)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("encode"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: self.gpu.pipeline_cache(),
        });
        self.gpu.note_a_pipeline_compiled();
        let e = Arc::new((pipeline, [g0, g1]));
        (self.encoders.lock().entry((encoding, format)))
            .or_insert(e)
            .clone()
    }

    pub(crate) fn encode(
        &self,
        work: &mut Recording,
        frame_px: &FramePixels,
        rect: Region,
        into: &EncodeTarget,
        spaces: Spaces,
        hold: &Hold,
    ) {
        let Spaces {
            working,
            light,
            output: out,
        } = spaces;
        let texel = [
            into.region.x - frame_px.origin[0],
            into.region.y - frame_px.origin[1],
        ];
        let abs_origin = into.region.origin();
        let scissor = Region::new(
            rect.x - into.region.x,
            rect.y - into.region.y,
            rect.w,
            rect.h,
        );
        let output_primaries = &out.space.primaries;
        let oklab_lms = OklabLms::of(output_primaries);
        let scene = SceneRendering::between(working, output_primaries);
        let range = DisplayRange::of(out);
        use crate::internal::EncodeTransfer as T;
        const ONLY_ROW: u32 = 0;
        let (tf, gamma, table) = match &out.space.transfer {
            TransferFn::Linear => (T::Linear, 1.0f32, None),
            TransferFn::Gamma(g) => (T::Gamma, *g as f32, None),
            TransferFn::Srgb => (T::Srgb, 1.0, None),
            TransferFn::Pq => (T::Pq, 1.0, None),
            TransferFn::Hlg => (T::Hlg, 1.0, None),
            other => (T::AtlasTable, 1.0, Some(self.transfer_table(other, hold))),
        };
        let levels = out.bit_depth.max_code().map(|n| n as f32).unwrap_or(0.0);
        assert!(
            levels > 0.0 || !writes_codes(into.texture.format()),
            "an integer target holds codes of a quantized depth, not {:?}",
            out.bit_depth
        );
        let params = EncodeParams {
            working_to_output: rgb_matrix(&working.primaries, output_primaries),
            working_to_inset: scene.working_to_inset,
            inset_to_output: scene.inset_to_output,
            output_to_oklab_lms: oklab_lms.from_rgb,
            oklab_lms_to_output: oklab_lms.to_rgb,
            origin: texel,
            framebuffer_origin_px: abs_origin,
            tf: tf.code(),
            gamma,
            levels_0_for_float_output: levels,
            dither: out.dither as u32,
            row: ONLY_ROW,
            signal_per_working_one: range.signal_per_working_one as f32,
            peak: range.peak_in_working as f32,
            light_is_scene_referred: (light == LightReference::Scene) as u32,
            scene_curve_ceiling: scene.curve.ceiling as f32,
            scene_curve_power: scene.curve.power as f32,
            scene_curve_half_ceiling_power: scene.curve.half_ceiling_power as f32,
            scene_diffuse_white: scene.curve.diffuse_white as f32,
            scene_curve_slope_at_diffuse_white: scene.curve.slope_at_diffuse_white as f32,
        };
        let atlas = table.as_ref().unwrap_or(&self.constants.no_rows);
        self.draw_encoded(
            work,
            Encoding::OutputSpace,
            frame_px,
            atlas,
            &params.bytes(),
            into,
            scissor,
        );
    }

    pub(crate) fn encode_mask_overlay(
        &self,
        work: &mut Recording,
        frame_px: &FramePixels,
        rect: Region,
        into: &EncodeTarget,
        overlay: &MaskOverlay,
    ) {
        let scissor = Region::new(
            rect.x - into.region.x,
            rect.y - into.region.y,
            rect.w,
            rect.h,
        );
        let params = crate::internal::MaskOverlayParams {
            origin: [
                into.region.x - frame_px.origin[0],
                into.region.y - frame_px.origin[1],
            ],
            opacity: overlay.opacity,
            color: overlay.color.map(|c| c as f32 / u8::MAX as f32),
        };
        self.draw_encoded(
            work,
            Encoding::MaskOverlay,
            frame_px,
            &self.constants.no_rows,
            &params.bytes(),
            into,
            scissor,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_encoded(
        &self,
        work: &mut Recording,
        encoding: Encoding,
        frame_px: &FramePixels,
        atlas: &Img,
        params: &[u8],
        into: &EncodeTarget,
        scissor: Region,
    ) {
        let e = self.encoder(encoding, into.texture.format());
        let k = &self.constants;
        let no_globals = BufferRange {
            offset: 0,
            size: CoreGlobals::size() as u64,
        };
        let g0 = [
            Res::Ring(&k.no_globals, no_globals),
            Res::Tex(&frame_px.img),
            Res::Tex(atlas),
            Res::Luts(&k.no_luts),
            Res::Buffer(&k.no_data),
            Res::Tex(&k.no_probe_data),
            Res::Tex(&k.no_image_under_dabs),
        ];
        work.reserve(&[params.len()]);
        let (ring, at) = work.stage(params);
        work.draw(
            &e.0,
            &e.1,
            [&g0, &[Res::Ring(&ring, at)]],
            (into.texture, into.view),
            scissor,
        );
    }
}
